mod packaging;
mod windows_image;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use parity_harness::capture::capture_scene;
use parity_harness::capture::SceneContext;
use parity_harness::capture_spec::{CaptureSpecFile, Gate, SceneSpec};
use parity_harness::desktop::{
    DesktopSceneServer, DesktopTarget, VirtualDisplay, WindowServer, DATA_DIR_PROFILE,
};
use parity_harness::fixture::{FixtureLayout, FIXTURE_FILE, REVISION_FILE};
use parity_harness::server::{database_rows, materialize_fixture, IsolatedServer, ServerClient};
use parity_harness::web::{check_bundle, WebTarget};
use parity_harness::web_suite::{run_web_suite, SettlePolicy, SystemPollClock, WebSuiteInputs};
use parity_harness::{
    check_current_contract, check_workspace, contract_coverage_path, contract_inventory_path,
    default_paths, generate_contract_coverage, generate_contract_inventory, generate_ledger,
    generate_source_map, load_json, merge_ledger_progress, prepare_server_identity,
    write_pretty_json, BaselineManifest, Ledger, VisualDiffThresholds,
};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessesToUpdate, System};

const IDLE_CPU_SETTLE: Duration = Duration::from_millis(500);
const MIN_IDLE_CPU_SAMPLES: usize = 10;
#[derive(Debug, Parser)]
#[command(name = "parity-harness")]
#[command(about = "Chro original/GPUI parity inventory and evidence validator")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check current packaging and the compiled wire contract.
    Check {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Compare the historical migration ledger with its pinned baseline.
    CheckHistorical {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    SyncLedger {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    SyncSourceMap {
        #[arg(long)]
        original: PathBuf,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    SyncContract {
        #[arg(long)]
        original: PathBuf,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    SyncContractCoverage {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Verify static runtime imports and optional desktop identity in a PE image.
    CheckWindowsBinary {
        binary: PathBuf,
        #[arg(long)]
        desktop_resources: bool,
    },

    PrepareServer {
        #[arg(long)]
        original: PathBuf,
        #[arg(long)]
        binary: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Verify the adjacent identity manifest against the final binary bytes
    /// and the embedded pinned baseline. Use this after platform signing.
    VerifyServer {
        #[arg(long)]
        binary: PathBuf,
    },
    /// Compare same-size original and GPUI captures and optionally emit a red
    /// heatmap plus a machine-readable report.
    VisualDiff {
        #[arg(long)]
        baseline: PathBuf,
        #[arg(long)]
        candidate: PathBuf,
        #[arg(long)]
        heatmap: Option<PathBuf>,
        #[arg(long)]
        report: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        pixel_channel_delta: u8,
        #[arg(long, default_value_t = 0.0)]
        max_mean_absolute_error: f64,
        #[arg(long, default_value_t = 0.0)]
        max_changed_pixel_ratio: f64,
    },
    /// Materialize the fixture spec into a fresh profile through a
    /// `parity-fixture` build of chro-server.
    MaterializeFixture {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        server: PathBuf,
        /// The profile to create (a desktop data directory's `backend/`).
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
    },
    /// Materialize the fixture twice into `<out>/first` and `<out>/second`
    /// and require the same revision, repository commit and database rows.
    VerifyFixture {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
    },
    /// Capture the spec's scenes from the desktop build; web-only smoke
    /// scenes are listed and skipped. On Linux the app runs on a virtual X
    /// display of the run's own; on macOS on the machine's window server,
    /// in the background, recording geometry only.
    DesktopCapture {
        #[arg(long)]
        spec: PathBuf,
        /// Data directory whose `backend/` holds the materialized fixture.
        #[arg(long)]
        data_dir: PathBuf,
        /// The desktop app built with the `parity-probe` feature.
        #[arg(long)]
        app: PathBuf,
        /// The `parity-fixture` chro-server that sets scene state.
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Only these scene ids (all when absent).
        #[arg(long = "scene")]
        scenes: Vec<String>,
        /// Materialize the fixture into `<data-dir>/backend` (it must not
        /// exist yet) with `--server`, and again for every scene after the
        /// first, removing `<data-dir>`, so no scene inherits another's state.
        #[arg(long)]
        materialize: bool,
        /// The virtual X display's number (Linux).
        #[arg(long, default_value_t = 99)]
        display: u32,
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
    },
    /// Capture the spec's scenes from the web client in headless Chromium.
    WebCapture {
        #[arg(long)]
        spec: PathBuf,
        /// A materialized fixture profile.
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        server: PathBuf,
        /// The assembled web bundle (index.html, build.json, ...).
        #[arg(long)]
        bundle: PathBuf,
        #[arg(long)]
        out: PathBuf,
        #[arg(long = "scene")]
        scenes: Vec<String>,
        /// Materialize the fixture into `--profile` (it must not exist yet)
        /// with `--server`, and again for every scene after the first, so no
        /// scene inherits another's state.
        #[arg(long)]
        materialize: bool,
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
    },
    /// Compare web captures with the Linux desktop captures and the macOS
    /// geometry of the same fixture: exact geometry, threshold-0 pixels
    /// outside declared surfaces and approved known differences, and
    /// identical surface interiors across two web runs.
    WebSuite {
        /// Fixture spec directory holding `captures.json`.
        #[arg(long)]
        spec: PathBuf,
        /// Web capture directory (`<scene>.png`, `<scene>.json`).
        #[arg(long)]
        web: PathBuf,
        /// Second web run of the same build, for surface interiors.
        #[arg(long)]
        web_repeat: PathBuf,
        /// Linux desktop capture directory.
        #[arg(long)]
        desktop: PathBuf,
        /// macOS probe snapshots (`<scene>.json`). Without them no scene
        /// that compares geometry passes.
        #[arg(long)]
        mac_geometry: Option<PathBuf>,
        #[arg(long)]
        ledger: PathBuf,
        /// Report JSON; heatmaps go to `heatmaps/` next to it.
        #[arg(long)]
        report: PathBuf,
        /// Repository root that ledger proof paths resolve against.
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Launch isolated native-app cold/warm runs, exercise deterministic
    /// render/input churn, and enforce startup/frame/input/RSS/idle budgets.
    PerfGate {
        #[arg(long)]
        app: PathBuf,
        /// Optional standalone server override; normal runs use the embedded server.
        #[arg(long)]
        server: Option<PathBuf>,
        #[arg(long, default_value = "docs/parity/performance-report.json")]
        output: PathBuf,
        #[arg(long, default_value_t = 10)]
        runs: usize,
        #[arg(long, default_value_t = 240)]
        frames: usize,
        #[arg(long, default_value_t = 3_000)]
        idle_ms: u64,
        #[arg(long, default_value_t = 60)]
        timeout_secs: u64,
        #[arg(long, default_value_t = 500.0)]
        max_first_paint_p95_ms: f64,
        #[arg(long, default_value_t = 15_000.0)]
        max_interactive_p95_ms: f64,
        #[arg(long, default_value_t = 16.667)]
        max_frame_p95_ms: f64,
        #[arg(long, default_value_t = 33.334)]
        max_present_p95_ms: f64,
        #[arg(long, default_value_t = 100.0)]
        max_input_p95_ms: f64,
        #[arg(long, default_value_t = 120)]
        min_frame_samples: usize,
        #[arg(long, default_value_t = 120)]
        min_present_samples: usize,
        #[arg(long, default_value_t = 120)]
        min_input_samples: usize,
        #[arg(long, default_value_t = 1_024.0)]
        max_peak_rss_mb: f64,
        #[arg(long, default_value_t = 5.0)]
        max_idle_cpu_percent: f32,
    },
}

fn main() -> Result<()> {
    let args = Args::parse();
    match args.command {
        Command::Check { root } => check(root),
        Command::CheckHistorical { root } => check_historical(root),
        Command::CheckWindowsBinary {
            binary,
            desktop_resources,
        } => {
            let bytes =
                std::fs::read(&binary).with_context(|| format!("read {}", binary.display()))?;
            windows_image::verify(&bytes, desktop_resources)?;
            println!("{}: Windows release image verified", binary.display());
            Ok(())
        }
        Command::SyncLedger { root } => sync_ledger(root),
        Command::SyncSourceMap { original, root } => sync_source_map(root, original),
        Command::SyncContract { original, root } => sync_contract(root, original),
        Command::SyncContractCoverage { root } => sync_contract_coverage(root),
        Command::PrepareServer {
            original,
            binary,
            output,
            root,
        } => prepare_server(root, original, binary, output),
        Command::VerifyServer { binary } => verify_server(binary),
        Command::VisualDiff {
            baseline,
            candidate,
            heatmap,
            report,
            pixel_channel_delta,
            max_mean_absolute_error,
            max_changed_pixel_ratio,
        } => visual_diff(
            baseline,
            candidate,
            heatmap,
            report,
            VisualDiffThresholds {
                pixel_channel_delta,
                max_mean_absolute_error,
                max_changed_pixel_ratio,
            },
        ),
        Command::MaterializeFixture {
            spec,
            server,
            out,
            timeout_secs,
        } => materialize(&spec, &server, &out, Duration::from_secs(timeout_secs)),
        Command::VerifyFixture {
            spec,
            server,
            out,
            timeout_secs,
        } => verify_fixture(&spec, &server, &out, Duration::from_secs(timeout_secs)),
        Command::DesktopCapture {
            spec,
            data_dir,
            app,
            server,
            out,
            scenes,
            materialize,
            display,
            timeout_secs,
        } => desktop_capture(DesktopCaptureOptions {
            spec,
            data_dir,
            app,
            server,
            out,
            scenes,
            materialize,
            display,
            timeout: Duration::from_secs(timeout_secs),
        }),
        Command::WebCapture {
            spec,
            profile,
            server,
            bundle,
            out,
            scenes,
            materialize,
            timeout_secs,
        } => web_capture(WebCaptureOptions {
            spec,
            profile,
            server,
            bundle,
            out,
            scenes,
            materialize,
            timeout: Duration::from_secs(timeout_secs),
        }),
        Command::WebSuite {
            spec,
            web,
            web_repeat,
            desktop,
            mac_geometry,
            ledger,
            report,
            root,
        } => {
            let heatmaps = report
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("heatmaps");
            web_suite(
                &WebSuiteInputs {
                    spec,
                    web,
                    web_repeat,
                    desktop,
                    mac_geometry,
                    ledger,
                    root,
                    heatmaps,
                },
                &report,
            )
        }
        Command::PerfGate {
            app,
            server,
            output,
            runs,
            frames,
            idle_ms,
            timeout_secs,
            max_first_paint_p95_ms,
            max_interactive_p95_ms,
            max_frame_p95_ms,
            max_present_p95_ms,
            max_input_p95_ms,
            min_frame_samples,
            min_present_samples,
            min_input_samples,
            max_peak_rss_mb,
            max_idle_cpu_percent,
        } => perf_gate(PerfGateOptions {
            app,
            server,
            output,
            runs,
            frames,
            idle_ms,
            timeout: Duration::from_secs(timeout_secs),
            max_first_paint_p95_ms,
            max_interactive_p95_ms,
            max_frame_p95_ms,
            max_present_p95_ms,
            max_input_p95_ms,
            min_frame_samples,
            min_present_samples,
            min_input_samples,
            max_peak_rss_mb,
            max_idle_cpu_percent,
        }),
    }
}

#[derive(Debug)]
struct PerfGateOptions {
    app: PathBuf,
    server: Option<PathBuf>,
    output: PathBuf,
    runs: usize,
    frames: usize,
    idle_ms: u64,
    timeout: Duration,
    max_first_paint_p95_ms: f64,
    max_interactive_p95_ms: f64,
    max_frame_p95_ms: f64,
    max_present_p95_ms: f64,
    max_input_p95_ms: f64,
    min_frame_samples: usize,
    min_present_samples: usize,
    min_input_samples: usize,
    max_peak_rss_mb: f64,
    max_idle_cpu_percent: f32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct PerfDistribution {
    count: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
}

#[derive(Clone, Debug, Serialize)]
struct PerfRunReport {
    kind: &'static str,
    run: usize,
    wall_ms: u64,
    first_window_visible_ms: f64,
    interactive_ready_ms: f64,
    backend_ready_ms: Option<f64>,
    frame: PerfDistribution,
    present: PerfDistribution,
    input: PerfDistribution,
    input_by_label: BTreeMap<String, PerfDistribution>,
    peak_rss_mb: f64,
    idle_cpu_samples: usize,
    idle_cpu_p95_percent: f32,
}

#[derive(Clone, Debug, Serialize)]
struct PerfGateThresholds {
    max_first_paint_p95_ms: f64,
    max_interactive_p95_ms: f64,
    max_frame_p95_ms: f64,
    max_present_p95_ms: f64,
    max_input_p95_ms: f64,
    min_frame_samples: usize,
    min_present_samples: usize,
    min_input_samples: usize,
    max_peak_rss_mb: f64,
    max_idle_cpu_percent: f32,
}

#[derive(Clone, Debug, Serialize)]
struct PerfGateSummary {
    schema_version: u32,
    generated_at_unix_ms: u128,
    app: String,
    server: String,
    runs: Vec<PerfRunReport>,
    cold_first_paint_p95_ms: f64,
    warm_first_paint_p95_ms: f64,
    interactive_ready_p95_ms: f64,
    frame_p95_ms: f64,
    present_p95_ms: f64,
    input_p95_ms: f64,
    minimum_frame_samples: usize,
    minimum_present_samples: usize,
    minimum_input_samples: usize,
    rss_scope: &'static str,
    peak_rss_mb: f64,
    idle_cpu_settle_ms: u64,
    minimum_idle_cpu_samples: usize,
    idle_cpu_p95_percent: f32,
    thresholds: PerfGateThresholds,
    failures: Vec<String>,
    passed: bool,
}

fn perf_gate(options: PerfGateOptions) -> Result<()> {
    anyhow::ensure!(
        options.app.is_file(),
        "app binary not found: {}",
        options.app.display()
    );
    if let Some(server) = &options.server {
        anyhow::ensure!(
            server.is_file(),
            "server binary not found: {}",
            server.display()
        );
        anyhow::ensure!(
            server.canonicalize()? != options.app.canonicalize()?,
            "--server must name a standalone server; omit it to use the embedded server"
        );
    }
    anyhow::ensure!(options.runs > 0, "--runs must be greater than zero");
    anyhow::ensure!(options.frames > 0, "--frames must be greater than zero");
    let temporary = tempfile::tempdir().context("create performance workspace")?;
    let warm_data = temporary.path().join("warm-data");
    let warm_config = temporary.path().join("warm-config");
    std::fs::create_dir_all(&warm_data)?;
    std::fs::create_dir_all(&warm_config)?;

    let mut reports = Vec::with_capacity(options.runs * 2);
    for run in 0..options.runs {
        let data = if run == 0 {
            warm_data.clone()
        } else {
            temporary.path().join(format!("cold-data-{run}"))
        };
        let config = if run == 0 {
            warm_config.clone()
        } else {
            temporary.path().join(format!("cold-config-{run}"))
        };
        std::fs::create_dir_all(&data)?;
        std::fs::create_dir_all(&config)?;
        reports.push(run_perf_process(
            &options,
            temporary.path(),
            "cold",
            run,
            &data,
            &config,
        )?);
    }
    for run in 0..options.runs {
        reports.push(run_perf_process(
            &options,
            temporary.path(),
            "warm",
            run,
            &warm_data,
            &warm_config,
        )?);
    }

    let cold_first_paint_p95_ms = percentile_f64(
        reports
            .iter()
            .filter(|report| report.kind == "cold")
            .map(|report| report.first_window_visible_ms),
        95,
    );
    let warm_first_paint_p95_ms = percentile_f64(
        reports
            .iter()
            .filter(|report| report.kind == "warm")
            .map(|report| report.first_window_visible_ms),
        95,
    );
    let interactive_ready_p95_ms =
        percentile_f64(reports.iter().map(|report| report.interactive_ready_ms), 95);
    let frame_p95_ms = reports
        .iter()
        .map(|report| report.frame.p95_ms)
        .fold(0.0_f64, f64::max);
    let present_p95_ms = reports
        .iter()
        .map(|report| report.present.p95_ms)
        .fold(0.0_f64, f64::max);
    let input_p95_ms = reports
        .iter()
        .map(|report| report.input.p95_ms)
        .fold(0.0_f64, f64::max);
    let minimum_frame_samples = reports
        .iter()
        .map(|report| report.frame.count)
        .min()
        .unwrap_or_default();
    let minimum_present_samples = reports
        .iter()
        .map(|report| report.present.count)
        .min()
        .unwrap_or_default();
    let minimum_input_samples = reports
        .iter()
        .map(|report| report.input.count)
        .min()
        .unwrap_or_default();
    let peak_rss_mb = reports
        .iter()
        .map(|report| report.peak_rss_mb)
        .fold(0.0_f64, f64::max);
    let minimum_idle_cpu_samples = reports
        .iter()
        .map(|report| report.idle_cpu_samples)
        .min()
        .unwrap_or_default();
    let idle_cpu_p95_percent =
        percentile_f32(reports.iter().map(|report| report.idle_cpu_p95_percent), 95);
    let thresholds = PerfGateThresholds {
        max_first_paint_p95_ms: options.max_first_paint_p95_ms,
        max_interactive_p95_ms: options.max_interactive_p95_ms,
        max_frame_p95_ms: options.max_frame_p95_ms,
        max_present_p95_ms: options.max_present_p95_ms,
        max_input_p95_ms: options.max_input_p95_ms,
        min_frame_samples: options.min_frame_samples,
        min_present_samples: options.min_present_samples,
        min_input_samples: options.min_input_samples,
        max_peak_rss_mb: options.max_peak_rss_mb,
        max_idle_cpu_percent: options.max_idle_cpu_percent,
    };
    let mut failures = Vec::new();
    check_budget(
        &mut failures,
        "cold first-paint P95",
        cold_first_paint_p95_ms,
        thresholds.max_first_paint_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "warm first-paint P95",
        warm_first_paint_p95_ms,
        thresholds.max_first_paint_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "interactive-ready P95",
        interactive_ready_p95_ms,
        thresholds.max_interactive_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "frame P95",
        frame_p95_ms,
        thresholds.max_frame_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "native present P95",
        present_p95_ms,
        thresholds.max_present_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "input P95",
        input_p95_ms,
        thresholds.max_input_p95_ms,
        "ms",
    );
    check_budget(
        &mut failures,
        "peak RSS",
        peak_rss_mb,
        thresholds.max_peak_rss_mb,
        "MiB",
    );
    check_budget(
        &mut failures,
        "idle CPU P95",
        f64::from(idle_cpu_p95_percent),
        f64::from(thresholds.max_idle_cpu_percent),
        "%",
    );
    if minimum_frame_samples < thresholds.min_frame_samples {
        failures.push(format!(
            "minimum frame samples {minimum_frame_samples} < {}",
            thresholds.min_frame_samples
        ));
    }
    if minimum_present_samples < thresholds.min_present_samples {
        failures.push(format!(
            "minimum native present samples {minimum_present_samples} < {}",
            thresholds.min_present_samples
        ));
    }
    if minimum_input_samples < thresholds.min_input_samples {
        failures.push(format!(
            "minimum input samples {minimum_input_samples} < {}",
            thresholds.min_input_samples
        ));
    }
    if minimum_idle_cpu_samples < MIN_IDLE_CPU_SAMPLES {
        failures.push(format!(
            "minimum steady-idle CPU samples {minimum_idle_cpu_samples} < {MIN_IDLE_CPU_SAMPLES}"
        ));
    }
    let passed = failures.is_empty();
    let summary = PerfGateSummary {
        schema_version: 4,
        generated_at_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        app: options.app.display().to_string(),
        server: options
            .server
            .as_ref()
            .map_or_else(|| "embedded".into(), |server| server.display().to_string()),
        runs: reports,
        cold_first_paint_p95_ms,
        warm_first_paint_p95_ms,
        interactive_ready_p95_ms,
        frame_p95_ms,
        present_p95_ms,
        input_p95_ms,
        minimum_frame_samples,
        minimum_present_samples,
        minimum_input_samples,
        rss_scope: "app_process_tree",
        peak_rss_mb,
        idle_cpu_settle_ms: IDLE_CPU_SETTLE.as_millis() as u64,
        minimum_idle_cpu_samples,
        idle_cpu_p95_percent,
        thresholds,
        failures,
        passed,
    };
    write_pretty_json(&options.output, &summary)?;
    println!(
        "performance gate: cold-paint-p95={:.2}ms warm-paint-p95={:.2}ms interactive-p95={:.2}ms frame-p95={:.2}ms present-p95={:.2}ms input-p95={:.2}ms rss={:.1}MiB idle-cpu-p95={:.2}% passed={}",
        summary.cold_first_paint_p95_ms,
        summary.warm_first_paint_p95_ms,
        summary.interactive_ready_p95_ms,
        summary.frame_p95_ms,
        summary.present_p95_ms,
        summary.input_p95_ms,
        summary.peak_rss_mb,
        summary.idle_cpu_p95_percent,
        summary.passed
    );
    if !summary.passed {
        anyhow::bail!(
            "performance parity gate failed: {}",
            summary.failures.join("; ")
        );
    }
    Ok(())
}

fn run_perf_process(
    options: &PerfGateOptions,
    temporary: &Path,
    kind: &'static str,
    run: usize,
    data: &Path,
    config: &Path,
) -> Result<PerfRunReport> {
    let report_path = temporary.join(format!("{kind}-{run}.json"));
    let idle_marker = temporary.join(format!("{kind}-{run}.idle"));
    let started = Instant::now();
    let mut command = process::std_command(&options.app);
    // Normal launches re-execute the app in embedded-server mode. Inheriting
    // a developer's override would measure a different backend and can launch
    // the GUI again with server arguments if the override names the app.
    command.env_remove("CHRO_GPUI_SERVER_BIN");
    if let Some(server) = &options.server {
        command.env("CHRO_GPUI_SERVER_BIN", server);
    }
    let mut child = command
        .arg(format!("--data-dir={}", data.display()))
        .env(
            "CHRO_PERF_LAUNCH_UNIX_NS",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_string(),
        )
        .env("CHRO_CONFIG_DIR", config)
        .env("CHRO_PERF", "1")
        .env("CHRO_PERF_REPORT", &report_path)
        .env("CHRO_PERF_IDLE_MARKER", &idle_marker)
        .env("CHRO_PERF_SCRIPT_FRAMES", options.frames.to_string())
        .env("CHRO_PERF_IDLE_MS", options.idle_ms.to_string())
        .env("CHRO_PERF_EXIT_AFTER_REPORT", "1")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| {
            format!(
                "launch {} performance run {kind}-{run}",
                options.app.display()
            )
        })?;
    let pid = Pid::from_u32(child.id());
    let mut system = System::new();
    let mut peak_rss_bytes = 0_u64;
    let mut idle_cpu = Vec::new();
    let mut idle_observed_at = None;
    let status = loop {
        if let Some(status) = child.try_wait().context("poll performance app")? {
            break status;
        }
        if started.elapsed() > options.timeout {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!(
                "performance run {kind}-{run} timed out after {:?}",
                options.timeout
            );
        }
        system.refresh_processes(ProcessesToUpdate::All);
        let (rss_bytes, cpu_percent) = process_tree_usage(&system, pid);
        peak_rss_bytes = peak_rss_bytes.max(rss_bytes);
        if idle_marker.is_file() {
            let observed_at = idle_observed_at.get_or_insert_with(Instant::now);
            // The first process sample after the marker still covers part of
            // the scripted render burst. Measure steady idle only after one
            // explicit settling interval; otherwise a sampling-boundary
            // artifact can dominate nearest-rank P95 for a three-second run.
            if observed_at.elapsed() >= IDLE_CPU_SETTLE {
                idle_cpu.push(cpu_percent);
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    anyhow::ensure!(
        status.success(),
        "performance run {kind}-{run} exited with {status}"
    );
    let report: serde_json::Value = load_json(&report_path)
        .with_context(|| format!("load performance report {}", report_path.display()))?;
    let milestone = |name: &str| -> Result<f64> {
        report["launch"]["milestones"]
            .as_array()
            .and_then(|milestones| {
                milestones
                    .iter()
                    .find(|milestone| milestone["name"] == name)
            })
            .and_then(|milestone| milestone["elapsed_ms"].as_f64())
            .with_context(|| format!("missing launch milestone {name} in {kind}-{run}"))
    };
    let distribution = |name: &str| -> Result<PerfDistribution> {
        serde_json::from_value(report["runtime"][name].clone())
            .with_context(|| format!("decode runtime distribution {name} in {kind}-{run}"))
    };
    Ok(PerfRunReport {
        kind,
        run,
        wall_ms: started.elapsed().as_millis() as u64,
        first_window_visible_ms: milestone("first_window_visible_ms")?,
        interactive_ready_ms: milestone("interactive_ready_ms")?,
        backend_ready_ms: milestone("backend_ready_ms").ok(),
        frame: distribution("frame")?,
        present: distribution("present")?,
        input: distribution("input")?,
        input_by_label: serde_json::from_value(report["runtime"]["input_by_label"].clone())
            .with_context(|| format!("decode runtime input labels in {kind}-{run}"))?,
        peak_rss_mb: peak_rss_bytes as f64 / (1024.0 * 1024.0),
        idle_cpu_samples: idle_cpu.len(),
        idle_cpu_p95_percent: percentile_f32(idle_cpu, 95),
    })
}

fn process_tree_usage(system: &System, root: Pid) -> (u64, f32) {
    let mut members = HashSet::from([root]);
    loop {
        let before = members.len();
        for (pid, process) in system.processes() {
            if process
                .parent()
                .is_some_and(|parent| members.contains(&parent))
            {
                members.insert(*pid);
            }
        }
        if members.len() == before {
            break;
        }
    }
    system
        .processes()
        .iter()
        .filter(|(pid, _)| members.contains(pid))
        .fold((0_u64, 0.0_f32), |(rss, cpu), (_, process)| {
            (
                rss.saturating_add(process.memory()),
                cpu + process.cpu_usage(),
            )
        })
}

fn percentile_f64(samples: impl IntoIterator<Item = f64>, percentile: usize) -> f64 {
    let mut samples = samples.into_iter().collect::<Vec<_>>();
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(f64::total_cmp);
    let percentile = percentile.clamp(1, 100);
    let index = (samples.len() * percentile).div_ceil(100).saturating_sub(1);
    samples[index]
}

fn percentile_f32(samples: impl IntoIterator<Item = f32>, percentile: usize) -> f32 {
    let mut samples = samples.into_iter().collect::<Vec<_>>();
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(f32::total_cmp);
    let percentile = percentile.clamp(1, 100);
    let index = (samples.len() * percentile).div_ceil(100).saturating_sub(1);
    samples[index]
}

fn check_budget(failures: &mut Vec<String>, label: &str, observed: f64, maximum: f64, unit: &str) {
    if observed > maximum {
        failures.push(format!("{label} {observed:.3}{unit} > {maximum:.3}{unit}"));
    }
}

fn visual_diff(
    baseline: PathBuf,
    candidate: PathBuf,
    heatmap: Option<PathBuf>,
    report_path: Option<PathBuf>,
    thresholds: VisualDiffThresholds,
) -> Result<()> {
    let report = parity_harness::compare_visual_captures(
        &baseline,
        &candidate,
        heatmap.as_deref(),
        thresholds,
    )?;
    if let Some(path) = report_path {
        write_pretty_json(&path, &report)?;
    }
    println!(
        "visual diff: {}x{} changed={}/{} ({:.6}%) mae={:.8} max_delta={} passed={}",
        report.width,
        report.height,
        report.changed_pixels,
        report.total_pixels,
        report.changed_pixel_ratio * 100.0,
        report.mean_absolute_error,
        report.max_channel_delta,
        report.passed
    );
    if !report.passed {
        anyhow::bail!(
            "visual parity gate failed: changed ratio {:.8} > {:.8} or MAE {:.8} > {:.8}",
            report.changed_pixel_ratio,
            report.thresholds.max_changed_pixel_ratio,
            report.mean_absolute_error,
            report.thresholds.max_mean_absolute_error
        );
    }
    Ok(())
}

fn materialize(spec: &Path, server: &Path, out: &Path, timeout: Duration) -> Result<()> {
    let materialized =
        materialize_fixture(spec, server, out, &mut SystemPollClock::default(), timeout)?;
    println!(
        "fixture {} (repository {}) materialized into {}: {}",
        materialized.prepared.revision,
        materialized.prepared.commit,
        out.display(),
        materialized.import
    );
    Ok(())
}

fn verify_fixture(spec: &Path, server: &Path, out: &Path, timeout: Duration) -> Result<()> {
    let mut results = Vec::new();
    for name in ["first", "second"] {
        let profile = out.join(name);
        let materialized = materialize_fixture(
            spec,
            server,
            &profile,
            &mut SystemPollClock::default(),
            timeout,
        )?;
        let rows = database_rows(&profile)?;
        std::fs::write(out.join(format!("{name}-rows.txt")), &rows)
            .with_context(|| format!("write the {name} rows"))?;
        results.push((materialized, rows));
    }
    let (first, first_rows) = &results[0];
    let (second, second_rows) = &results[1];
    let same_rows = first_rows == second_rows;
    let report = serde_json::json!({
        "revision": [first.prepared.revision, second.prepared.revision],
        "commit": [first.prepared.commit, second.prepared.commit],
        "import": [first.import, second.import],
        "row_lines": first_rows.lines().count(),
        "identical_rows": same_rows,
    });
    write_pretty_json(&out.join("verify-fixture.json"), &report)?;
    println!("{report}");
    if first.prepared != second.prepared || !same_rows {
        anyhow::bail!(
            "materializing twice differed; compare {} and {}",
            out.join("first-rows.txt").display(),
            out.join("second-rows.txt").display()
        );
    }
    Ok(())
}

/// The spec's scenes, narrowed to `selected` ids when any are given; an id
/// that names no scene is an error.
fn selected_scenes(spec: &Path, selected: &[String]) -> Result<Vec<SceneSpec>> {
    let scenes = CaptureSpecFile::load(spec)?.scenes();
    for id in selected {
        if !scenes.iter().any(|scene| scene.id == *id) {
            anyhow::bail!("the spec has no scene {id}");
        }
    }
    Ok(scenes
        .into_iter()
        .filter(|scene| selected.is_empty() || selected.contains(&scene.id))
        .collect())
}

const SETTLE_INTERVAL: Duration = Duration::from_millis(100);

/// The frozen time of the fixture in `spec`.
/// What the scenes of a run share: the fixture of `spec` materialized into
/// `profile`.
fn scene_context(spec: &Path, profile: &Path) -> Result<SceneContext> {
    let layout: FixtureLayout = load_json(&spec.join(FIXTURE_FILE))?;
    let revision = std::fs::read_to_string(profile.join(REVISION_FILE))
        .with_context(|| format!("read the fixture revision of {}", profile.display()))?;
    Ok(SceneContext {
        fixture_revision: revision.trim().to_string(),
        fixture_clock: layout.clock,
        projects: layout.projects,
    })
}

struct DesktopCaptureOptions {
    spec: PathBuf,
    data_dir: PathBuf,
    app: PathBuf,
    server: PathBuf,
    out: PathBuf,
    scenes: Vec<String>,
    materialize: bool,
    display: u32,
    timeout: Duration,
}

fn desktop_capture(options: DesktopCaptureOptions) -> Result<()> {
    let scenes = selected_scenes(&options.spec, &options.scenes)?;
    if options.materialize {
        materialize(
            &options.spec,
            &options.server,
            &options.data_dir.join(DATA_DIR_PROFILE),
            options.timeout,
        )?;
    }
    let largest = scenes
        .iter()
        .map(SceneSpec::capture_size)
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .fold((0, 0), |(w, h), (sw, sh)| (w.max(sw), h.max(sh)));
    // macOS has one window server, the user's: the parity build keeps its
    // window in the background there, and the run starts no display.
    let display = if cfg!(target_os = "macos") {
        None
    } else {
        Some(VirtualDisplay::start(
            options.display,
            largest,
            options.timeout,
        )?)
    };
    let windows = match &display {
        Some(display) => WindowServer::VirtualX11 {
            display: display.display().to_string(),
        },
        None => WindowServer::Shared,
    };
    let context = scene_context(&options.spec, &options.data_dir.join(DATA_DIR_PROFILE))?;
    let mut target = DesktopTarget::new(&options.app, &options.data_dir, windows, options.timeout)?;
    let mut server = DesktopSceneServer::new(&options.server, &options.data_dir, options.timeout);
    let settle = SettlePolicy {
        timeout: options.timeout,
        interval: SETTLE_INTERVAL,
    };
    let mut failures = Vec::new();
    let mut first = true;
    for scene in &scenes {
        if scene.gate == Gate::Smoke {
            println!("{}: skipped (a web-only smoke scene)", scene.id);
            continue;
        }
        // Client and server state a scene leaves (tabs, drafts, UI state)
        // must not reach the next one: each starts from a fresh profile.
        if options.materialize && !first {
            fresh_profile(
                &options.spec,
                &options.server,
                &options.data_dir,
                &options.data_dir.join(DATA_DIR_PROFILE),
                options.timeout,
            )?;
        }
        first = false;
        match capture_scene(
            scene,
            &context,
            &mut target,
            &mut server,
            &mut SystemPollClock::default(),
            settle,
            &options.out,
        ) {
            Ok(snapshot) => println!(
                "{}: captured, {} regions, {} surfaces",
                scene.id,
                snapshot.elements.len(),
                snapshot.surfaces.len()
            ),
            Err(error) => {
                println!("{}: failed: {error:#}", scene.id);
                failures.push(scene.id.clone());
            }
        }
    }
    if !failures.is_empty() {
        anyhow::bail!("desktop capture failed for {}", failures.join(", "));
    }
    Ok(())
}

/// Remove `owned` (a directory this run materialized into) and materialize
/// the fixture into `profile` again.
fn fresh_profile(
    spec: &Path,
    server: &Path,
    owned: &Path,
    profile: &Path,
    timeout: Duration,
) -> Result<()> {
    std::fs::remove_dir_all(owned).with_context(|| format!("remove {}", owned.display()))?;
    materialize(spec, server, profile, timeout)
}

struct WebCaptureOptions {
    spec: PathBuf,
    profile: PathBuf,
    server: PathBuf,
    bundle: PathBuf,
    out: PathBuf,
    scenes: Vec<String>,
    materialize: bool,
    timeout: Duration,
}

fn web_capture(options: WebCaptureOptions) -> Result<()> {
    check_bundle(&options.bundle)?;
    let scenes = selected_scenes(&options.spec, &options.scenes)?;
    if options.materialize {
        materialize(
            &options.spec,
            &options.server,
            &options.profile,
            options.timeout,
        )?;
    }
    let start_server = || {
        IsolatedServer::start(
            &options.server,
            &options.profile,
            Some(&options.bundle),
            &mut SystemPollClock::default(),
            options.timeout,
        )
    };
    let mut running = start_server()?;
    let context = scene_context(&options.spec, &options.profile)?;
    // One browser per device scale and renderer, started when its first
    // scene comes.
    let mut browsers: Vec<WebTarget> = Vec::new();
    let mut server = ServerClient::for_runtime(running.runtime())?;
    let settle = SettlePolicy {
        timeout: options.timeout,
        interval: SETTLE_INTERVAL,
    };
    let mut failures = Vec::new();
    let mut first = true;
    for scene in &scenes {
        // Each scene starts from a fresh profile (see desktop_capture).
        if options.materialize && !first {
            running.stop()?;
            fresh_profile(
                &options.spec,
                &options.server,
                &options.profile,
                &options.profile,
                options.timeout,
            )?;
            running = start_server()?;
            server = ServerClient::for_runtime(running.runtime())?;
            for browser in &mut browsers {
                browser.use_server(ServerClient::for_runtime(running.runtime())?);
            }
        }
        first = false;
        let index = match browsers.iter().position(|browser| browser.serves(scene)) {
            Some(index) => index,
            None => {
                browsers.push(WebTarget::launch(
                    ServerClient::for_runtime(running.runtime())?,
                    options.timeout,
                    scene.scale,
                    scene.renderer,
                )?);
                browsers.len() - 1
            }
        };
        match capture_scene(
            scene,
            &context,
            &mut browsers[index],
            &mut server,
            &mut SystemPollClock::default(),
            settle,
            &options.out,
        ) {
            Ok(_) => println!("{}: captured", scene.id),
            Err(error) => {
                println!("{}: failed: {error:#}", scene.id);
                failures.push(scene.id.clone());
            }
        }
    }
    drop(browsers);
    running.stop()?;
    if !failures.is_empty() {
        anyhow::bail!("web capture failed for {}", failures.join(", "));
    }
    Ok(())
}

fn web_suite(inputs: &WebSuiteInputs, report_path: &Path) -> Result<()> {
    let report = run_web_suite(inputs)?;
    write_pretty_json(report_path, &report)?;
    for issue in &report.ledger_issues {
        println!(
            "ledger {}: {}",
            issue.entry.as_deref().unwrap_or("(file)"),
            issue.problem
        );
    }
    for scene in &report.scenes {
        let pixels = scene.pixels.as_ref().map_or_else(
            || "geometry only".to_string(),
            |pixels| {
                format!(
                    "changed={} surfaces={} explained={} unexplained={} surface_repeat={}",
                    pixels.classification.changed,
                    pixels.classification.inside_declared_surfaces,
                    pixels.classification.explained.values().sum::<u64>(),
                    pixels.classification.unexplained,
                    pixels.surface_repeat_changed
                )
            },
        );
        let mac = scene.geometry_vs_mac.as_ref().map_or_else(
            || "none".to_string(),
            |mismatches| mismatches.len().to_string(),
        );
        println!(
            "{}: geometry linux={} mac={mac} repeat={} {pixels} passed={}{}",
            scene.scene,
            scene.geometry_vs_linux.len(),
            scene.geometry_web_repeat.len(),
            scene.passed,
            scene
                .error
                .as_deref()
                .map_or_else(String::new, |error| format!(" error: {error}"))
        );
    }
    if !report.passed {
        anyhow::bail!("web parity suite failed; see {}", report_path.display());
    }
    Ok(())
}

fn check(root: PathBuf) -> Result<()> {
    packaging::check(&root)?;
    let routes = check_current_contract()?;
    println!("current packaging and contract: routes={routes}");
    Ok(())
}

fn check_historical(root: PathBuf) -> Result<()> {
    let (baseline, ledger, source_map, capture) = default_paths();
    let report = check_workspace(
        &root,
        &PathBuf::from("docs/20260801_chro-orig-to-gpui-fidelity-port-plan.md"),
        &baseline,
        &ledger,
        &source_map,
        &capture,
    )?;
    println!(
        "parity inventory: parent_ids={} source_files={} routes_typed={} routes_lossless_raw={} missing={} partial={} parity={} blocked={} superseded={}",
        report.parent_ids,
        report.source_files,
        report.typed_routes,
        report.lossless_raw_routes,
        report.missing,
        report.partial,
        report.parity,
        report.blocked,
        report.superseded
    );
    if report.missing != 0 || report.partial != 0 || report.blocked != 0 {
        anyhow::bail!(
            "parity completion gate failed: missing={} partial={} blocked={}",
            report.missing,
            report.partial,
            report.blocked
        );
    }
    Ok(())
}

fn sync_ledger(root: PathBuf) -> Result<()> {
    let (baseline_path, ledger_path, _, _) = default_paths();
    let baseline: BaselineManifest = load_json(&root.join(&baseline_path))?;
    let plan_path = root.join("docs/20260801_chro-orig-to-gpui-fidelity-port-plan.md");
    let plan = std::fs::read_to_string(&plan_path)
        .with_context(|| format!("read {}", plan_path.display()))?;
    let generated = generate_ledger(&plan, &baseline)?;
    let ledger_path = root.join(ledger_path);
    let ledger = if ledger_path.exists() {
        let existing: Ledger = load_json(&ledger_path)?;
        merge_ledger_progress(generated, existing)?
    } else {
        generated
    };
    write_pretty_json(&ledger_path, &ledger)
}

fn sync_source_map(root: PathBuf, original: PathBuf) -> Result<()> {
    let (baseline_path, _, source_map_path, _) = default_paths();
    let baseline: BaselineManifest = load_json(&root.join(&baseline_path))?;
    let source_map = generate_source_map(&original, &baseline)?;
    write_pretty_json(&root.join(source_map_path), &source_map)
}

fn sync_contract(root: PathBuf, original: PathBuf) -> Result<()> {
    let (baseline_path, _, _, _) = default_paths();
    let baseline: BaselineManifest = load_json(&root.join(&baseline_path))?;
    let inventory = generate_contract_inventory(&original, &baseline)?;
    let output = root.join(contract_inventory_path());
    write_pretty_json(&output, &inventory)?;
    println!(
        "generated {} routes from {} router files into {}",
        inventory.routes.len(),
        inventory.source_files.len(),
        output.display()
    );
    Ok(())
}

fn sync_contract_coverage(root: PathBuf) -> Result<()> {
    let coverage = generate_contract_coverage();
    let output = root.join(contract_coverage_path());
    write_pretty_json(&output, &coverage)?;
    println!(
        "generated support coverage for {} routes into {}",
        coverage.routes.len(),
        output.display()
    );
    Ok(())
}

fn prepare_server(
    root: PathBuf,
    original: PathBuf,
    binary: PathBuf,
    output: Option<PathBuf>,
) -> Result<()> {
    let (baseline_path, _, _, _) = default_paths();
    let baseline: BaselineManifest = load_json(&root.join(&baseline_path))?;
    let identity = prepare_server_identity(&original, &binary, &baseline)?;
    let output = output.unwrap_or_else(|| {
        let file_name = binary
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("chro-server");
        binary.with_file_name(format!("{file_name}.identity.json"))
    });
    write_pretty_json(&output, &identity)?;
    println!("prepared backend identity {}", output.display());
    Ok(())
}

fn verify_server(binary: PathBuf) -> Result<()> {
    let identity = backend_client::identity::verify_server_binary(
        &binary,
        backend_client::IdentityPolicy::CompatibleContract,
    )?
    .context("strict backend verification returned no identity")?;
    println!(
        "verified backend {} source={} version={} sha256={}",
        binary.display(),
        identity.source_commit,
        identity.server_version,
        identity.binary_sha256
    );
    Ok(())
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn nearest_rank_percentiles_are_stable_for_small_and_unsorted_samples() {
        let values = [40.0, 10.0, 30.0, 20.0];
        assert_eq!(percentile_f64(values, 50), 20.0);
        assert_eq!(percentile_f64(values, 95), 40.0);
        assert_eq!(percentile_f64(values, 0), 10.0);
        assert_eq!(percentile_f64(values, 101), 40.0);
        assert_eq!(percentile_f64([], 95), 0.0);
        assert_eq!(percentile_f32([1.0, 3.0, 2.0], 95), 3.0);
    }

    #[test]
    fn a_budget_failure_includes_the_observed_limit_and_unit() {
        let mut failures = Vec::new();
        check_budget(&mut failures, "frame P95", 16.667, 16.667, "ms");
        assert!(failures.is_empty());
        check_budget(&mut failures, "frame P95", 17.0, 16.667, "ms");
        assert_eq!(failures, ["frame P95 17.000ms > 16.667ms".to_owned()]);
    }

    #[test]
    fn performance_runs_default_to_ten_with_the_embedded_backend() {
        let args =
            Args::try_parse_from(["parity-harness", "perf-gate", "--app", "/tmp/app"]).unwrap();
        let Command::PerfGate { server, runs, .. } = args.command else {
            panic!("expected performance command");
        };
        assert!(server.is_none());
        assert_eq!(runs, 10);
    }
}
