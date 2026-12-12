//! The desktop's side of performance measurement: the launch clock (with
//! the harness's spawn stamp), the `CHRO_PERF*` switches, periodic report
//! files, CPU and memory probes and the idle callback profiler's thread
//! clock. The measurements themselves live in the shared metrics model.

use std::collections::VecDeque;
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ui_core::host::Tick;

use ::shell::metrics::{LaunchMetrics, RuntimeSnapshot, RuntimeSource};

/// The process's launch metrics, measured from `start` (main entry) or,
/// under the isolated harness, from the stamp it took before spawning.
pub fn launch_metrics(start: Instant) -> LaunchMetrics {
    let enabled = runtime_enabled();
    // The isolated harness stamps the launch immediately before spawn,
    // including dynamic-loader and pre-metrics initialization time. Normal
    // launches use main entry's monotonic clock without a wall-clock hop.
    let start = if enabled {
        std::env::var("CHRO_PERF_LAUNCH_UNIX_NS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|nanos| UNIX_EPOCH.checked_add(Duration::from_nanos(nanos)))
            .and_then(|origin| SystemTime::now().duration_since(origin).ok())
            .filter(|elapsed| *elapsed <= Duration::from_secs(60))
            .and_then(|elapsed| Instant::now().checked_sub(elapsed))
            .unwrap_or(start)
    } else {
        start
    };
    let now: ::shell::metrics::TimeSource =
        Arc::new(move || Tick(u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)));
    let metrics = LaunchMetrics::new(Tick(0), now, enabled).with_mark_observer(Arc::new(
        |name, elapsed_ms| {
            tracing::info!(
                target: "chro_launch",
                metric = name,
                elapsed_ms,
                restored_syntax_languages = syntax_tables::loaded_tables().0,
                restored_syntax_bytes = syntax_tables::loaded_tables().1,
                decoded_viewer_bundles = browser_view::decoded_bundle_count(),
            );
        },
    ));
    ::shell::metrics::idle::install(idle_level(), thread_cpu_ns, {
        let origin = Instant::now();
        Arc::new(move || Tick(u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)))
    });
    if enabled {
        start_periodic_reports(&metrics, start);
    }
    metrics
}

/// The performance harness's host: settings from `CHRO_PERF_*` variables,
/// the process's clocks and atomic report files. Present only when a run
/// asks for a report.
pub struct DesktopPerformanceHost {
    origin: Instant,
}

impl DesktopPerformanceHost {
    pub fn from_environment() -> Option<Self> {
        std::env::var_os("CHRO_PERF_REPORT").map(|_| Self {
            origin: Instant::now(),
        })
    }
}

impl ::shell::performance_host::PerformanceHost for DesktopPerformanceHost {
    fn setting(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn now(&self) -> Tick {
        Tick(u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX))
    }

    fn thread_cpu_seconds(&self) -> Option<f64> {
        current_thread_cpu_seconds()
    }

    fn process_cpu_seconds(&self) -> Option<f64> {
        current_process_cpu_seconds()
    }

    fn process_id(&self) -> u32 {
        std::process::id()
    }

    fn write(&self, path: &Path, contents: &str) -> Result<(), String> {
        write_atomic_report(path, contents).map_err(|error| error.to_string())
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn stream_traffic(
        &self,
    ) -> std::collections::BTreeMap<String, ui_core::host::traffic::RouteTraffic> {
        backend_client::traffic::snapshot()
    }

    fn auxiliary_window(&self) -> Option<gpui::AnyWindowHandle> {
        crate::host::edge::window_handle().map(Into::into)
    }

    #[cfg(target_os = "macos")]
    fn describe_window(&self, window: &gpui::Window, metadata: &mut serde_json::Value) {
        use objc2::runtime::AnyObject;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
                // GPUI owns this live view. All calls are synchronous on the
                // window's main thread; no object pointer escapes this scope.
                let view = handle.ns_view.as_ptr().cast::<AnyObject>();
                let native: *mut AnyObject = unsafe { objc2::msg_send![view, window] };
                if !native.is_null() {
                    let number: isize = unsafe { objc2::msg_send![native, windowNumber] };
                    metadata["native_window_id"] = serde_json::json!(number);
                    let key: bool = unsafe { objc2::msg_send![native, isKeyWindow] };
                    metadata["native_is_key"] = serde_json::json!(key);
                    let mtm = objc2::MainThreadMarker::new().unwrap();
                    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                    metadata["native_app_active"] = serde_json::json!(app.isActive());
                    metadata["native_key_window_id"] =
                        app.keyWindow().map(|window| window.windowNumber()).into();
                    let screen: *mut AnyObject = unsafe { objc2::msg_send![native, screen] };
                    if !screen.is_null() {
                        let supported: bool = unsafe {
                            objc2::msg_send![screen, respondsToSelector: objc2::sel!(maximumFramesPerSecond)]
                        };
                        if supported {
                            let fps: isize =
                                unsafe { objc2::msg_send![screen, maximumFramesPerSecond] };
                            if fps > 0 {
                                metadata["maximum_fps"] = serde_json::json!(fps);
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn describe_window(&self, _window: &gpui::Window, _metadata: &mut serde_json::Value) {}

    fn deactivate_app(&self) {
        #[cfg(target_os = "macos")]
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            objc2_app_kit::NSApplication::sharedApplication(mtm).deactivate();
        }
    }
}

/// Every 30 s, the runtime samples and resident memory to
/// `CHRO_PERF_DIR` (default: the profile's `perf` folder).
fn start_periodic_reports(metrics: &LaunchMetrics, start: Instant) {
    let runtime = metrics.runtime_handle();
    let directory = std::env::var_os("CHRO_PERF_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| settings::app_data_dir().join("perf"));
    let path = directory.join(format!("frontend-{}.json", std::process::id()));
    let _ = crate::external_io::spawn(async move {
        let mut memory = VecDeque::new();
        let mut tick = 0_u64;
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let Some(runtime) = runtime.upgrade() else {
                break;
            };
            if let Some(bytes) = resident_memory_bytes() {
                if memory.len() == 180 {
                    memory.pop_front();
                }
                memory.push_back((start.elapsed().as_millis() as u64, bytes));
            }
            tick += 1;
            if tick.is_multiple_of(3) {
                let snapshot = runtime.lock().unwrap().snapshot();
                let report = periodic_report(snapshot, memory.make_contiguous());
                match serde_json::to_string_pretty(&report) {
                    Ok(report) => {
                        if let Err(error) = write_atomic_report(&path, &report) {
                            tracing::warn!(%error,"performance report write failed");
                        }
                    }
                    Err(error) => tracing::warn!(%error,"performance report encoding failed"),
                }
            }
        }
    });
}

/// `CHRO_PERF_IDLE_CALLBACKS`: 1 profiles callback scopes, 2 their details.
fn idle_level() -> u8 {
    std::env::var("CHRO_PERF_IDLE_CALLBACKS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// CPU time of the calling thread, for the idle callback profiler.
fn thread_cpu_ns() -> Option<u64> {
    #[cfg(unix)]
    {
        let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // A successful clock query initializes the complete timespec.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) } == 0 {
            let time = unsafe { time.assume_init() };
            return Some(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64);
        }
    }
    None
}

fn runtime_enabled() -> bool {
    env_flag_enabled("CHRO_PERF")
}

pub fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

fn periodic_report(runtime: RuntimeSnapshot, memory: &[(u64, u64)]) -> serde_json::Value {
    serde_json::json!({"timestamp":chrono::Utc::now().to_rfc3339(),"pid":std::process::id(),"runtime":runtime,
        "memory":memory.iter().map(|(elapsed_ms,resident_bytes)|serde_json::json!({"elapsed_ms":elapsed_ms,"resident_bytes":resident_bytes})).collect::<Vec<_>>()})
}

/// Kernel accounting for the calling (UI) thread, rather than process CPU.
pub fn current_thread_cpu_seconds() -> Option<f64> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn mach_port_deallocate(
                task: libc::mach_port_t,
                name: libc::mach_port_t,
            ) -> libc::kern_return_t;
        }
        let mut info = std::mem::MaybeUninit::<libc::thread_basic_info>::zeroed();
        let mut count = libc::THREAD_BASIC_INFO_COUNT;
        // Acquire our own send right, query the fixed-size kernel structure,
        // and release the right even if the query fails.
        #[allow(deprecated)]
        let result = unsafe {
            let thread = libc::mach_thread_self();
            let result = libc::thread_info(
                thread,
                libc::THREAD_BASIC_INFO as u32,
                info.as_mut_ptr().cast(),
                &mut count,
            );
            mach_port_deallocate(libc::mach_task_self(), thread);
            result
        };
        if result == libc::KERN_SUCCESS {
            // A successful query initialized the complete basic-info value.
            let info = unsafe { info.assume_init() };
            return Some(
                f64::from(info.user_time.seconds)
                    + f64::from(info.system_time.seconds)
                    + f64::from(info.user_time.microseconds + info.system_time.microseconds)
                        / 1_000_000.0,
            );
        }
    }
    None
}

fn resident_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::mach_task_basic_info>::zeroed();
        let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
        // The kernel fills exactly the declared basic-info structure.
        #[allow(deprecated)]
        // Stable system ABI; the binding recommends an additional wrapper crate.
        let result = unsafe {
            libc::task_info(
                libc::mach_task_self_,
                libc::MACH_TASK_BASIC_INFO,
                info.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if result == libc::KERN_SUCCESS {
            Some(unsafe { info.assume_init() }.resident_size)
        } else {
            None
        }
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()?
            .lines()
            .find_map(|line| {
                line.strip_prefix("VmRSS:")
                    .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
                    .map(|kb| kb * 1024)
            })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

pub fn write_atomic_report(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("chro-perf.json");
    let temporary = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    drop(file);
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// CPU across this UI process's threads; excludes its separate server process.
pub(crate) fn current_process_cpu_seconds() -> Option<f64> {
    #[cfg(unix)]
    {
        // getrusage fills this process's record; no other process is accessed.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
            return None;
        }
        Some(
            usage.ru_utime.tv_sec as f64
                + usage.ru_utime.tv_usec as f64 / 1_000_000.0
                + usage.ru_stime.tv_sec as f64
                + usage.ru_stime.tv_usec as f64 / 1_000_000.0,
        )
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_reports_preserve_native_long_tasks_and_memory_samples() {
        let now = Tick(1_000_000_000);
        let metrics = LaunchMetrics::new(Tick(0), Arc::new(move || now), true);
        metrics.finish_render(Tick(now.0 - 51_000), 1, "other");
        metrics.finish_render(Tick(now.0 - 10_000), 1, "other");
        assert_eq!(metrics.runtime_snapshot().long_frames, 1);
        let report = periodic_report(metrics.runtime_snapshot(), &[(10, 1234), (20, 2345)]);
        assert_eq!(report["memory"][1]["resident_bytes"], 2345);
        assert_eq!(report["runtime"]["long_frames"], 1);
    }

    #[test]
    fn performance_reports_are_atomically_replaced_without_a_temp_leak() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("report.json");
        write_atomic_report(&path, "{\"run\":1}\n").unwrap();
        write_atomic_report(&path, "{\"run\":2}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"run\":2}\n");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
