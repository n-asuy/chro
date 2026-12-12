//! Headless cold-start probe: server spawn to the first projects response and
//! the first tasks snapshot, without a window.
//!
//! It drives the same supervisor (`start_with_progress`) the desktop app uses,
//! then issues the desktop session driver's first reads in the same order: the
//! UI-state document and the project list together, then the all-projects task
//! stream. Backend `startup_phase` dev events are joined onto the probe's own
//! monotonic clock through their one-time Unix anchor.
//!
//! ```text
//! cold_start_probe --server <chro-server> --root <empty dir> [--runs 10] [--mode cold|warm]
//! ```
//!
//! `cold` gives every run a new profile, so the database is created and fully
//! migrated. `warm` primes one profile with an unmeasured run (and one seeded
//! project) and then measures repeated launches against it. Every run gets its
//! own dev-event directory, so phases never mix between launches. All files
//! live under `--root`; `HOME` points there too, so nothing outside it is read
//! or written by the server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use backend_client::stream::StreamEvent;
use backend_client::supervisor::{start_with_progress, BackendConfig, BackendStartupStage};
use backend_client::{identity::IdentityPolicy, BackendHandle};
use serde_json::{json, Value};

/// Ordered segments reported in the summary: (name, from point, to point).
const SEGMENTS: &[(&str, &str, &str)] = &[
    (
        "spawn_to_server_entered",
        "client.spawned",
        "backend.server_entered",
    ),
    (
        "login_shell_path",
        "backend.login_path_started",
        "backend.login_path_finished",
    ),
    (
        "hook_database_pool",
        "backend.db_hook_pool_open_started",
        "backend.db_hook_pool_open_finished",
    ),
    (
        "primary_database_pool",
        "backend.db_primary_pool_open_started",
        "backend.db_primary_pool_open_finished",
    ),
    (
        "executor_profile_detect",
        "backend.executor_profile_detect_started",
        "backend.executor_profile_detect_finished",
    ),
    (
        "event_hydrate",
        "backend.event_hydrate_started",
        "backend.event_hydrate_finished",
    ),
    (
        "runtime_bootstrap",
        "backend.runtime_bootstrap_started",
        "backend.runtime_bootstrap_finished",
    ),
    (
        "orphan_cleanup",
        "backend.orphan_cleanup_started",
        "backend.orphan_cleanup_finished",
    ),
    (
        "legacy_general_adoption",
        "backend.legacy_general_adoption_started",
        "backend.legacy_general_adoption_finished",
    ),
    (
        "mobile_hub",
        "backend.mobile_hub_started",
        "backend.mobile_hub_finished",
    ),
    (
        "server_entered_to_startup_gate",
        "backend.server_entered",
        "backend.startup_gate_opened",
    ),
    (
        "http_router_build",
        "backend.http_router_build_started",
        "backend.http_router_build_finished",
    ),
    (
        "router_built_to_serving",
        "backend.http_router_build_finished",
        "backend.http_serving_started",
    ),
    (
        "server_entered_to_serving",
        "backend.server_entered",
        "backend.http_serving_started",
    ),
    ("spawn_to_healthy", "client.spawned", "client.healthy"),
    (
        "healthy_to_authenticated",
        "client.healthy",
        "client.authenticated",
    ),
    (
        "authenticated_to_first_reads",
        "client.authenticated",
        "client.first_reads_started",
    ),
    (
        "ui_state_rpc",
        "client.first_reads_started",
        "client.ui_state_received",
    ),
    (
        "projects_rpc",
        "client.first_reads_started",
        "client.projects_received",
    ),
    (
        "tasks_stream_snapshot",
        "client.tasks_subscribed",
        "client.tasks_snapshot",
    ),
    (
        "spawn_to_first_projects",
        "client.spawned",
        "client.projects_received",
    ),
    (
        "spawn_to_tasks_snapshot",
        "client.spawned",
        "client.tasks_snapshot",
    ),
];

struct Options {
    server: PathBuf,
    root: PathBuf,
    runs: usize,
    warm: bool,
}

fn parse_options() -> Result<Options> {
    let mut server = None;
    let mut root = None;
    let mut runs = 10;
    let mut warm = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--server" => server = Some(PathBuf::from(value()?)),
            "--root" => root = Some(PathBuf::from(value()?)),
            "--runs" => runs = value()?.parse().context("--runs must be a number")?,
            "--mode" => {
                warm = match value()?.as_str() {
                    "cold" => false,
                    "warm" => true,
                    other => bail!("unknown --mode {other}; use cold or warm"),
                }
            }
            other => bail!("unknown argument {other}"),
        }
    }
    let root = root.context("--root is required")?;
    if root.exists() && std::fs::read_dir(&root)?.next().is_some() {
        bail!("--root {} must be empty or absent", root.display());
    }
    std::fs::create_dir_all(&root)?;
    Ok(Options {
        server: std::fs::canonicalize(server.context("--server is required")?)?,
        root: std::fs::canonicalize(&root)?,
        runs,
        warm,
    })
}

/// One launch's clock: an `Instant` origin and the Unix time read at it.
struct Clock {
    origin: Instant,
    origin_unix_ns: u128,
    points: Mutex<BTreeMap<String, f64>>,
}

impl Clock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            origin_unix_ns: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            points: Mutex::new(BTreeMap::new()),
        }
    }

    fn mark(&self, name: &str) {
        let elapsed = self.origin.elapsed().as_secs_f64() * 1_000.0;
        self.points
            .lock()
            .unwrap()
            .entry(format!("client.{name}"))
            .or_insert(elapsed);
    }

    fn backend(&self, phase: &str, observed_unix_ns: u128) {
        let elapsed = (observed_unix_ns as f64 - self.origin_unix_ns as f64) / 1_000_000.0;
        self.points
            .lock()
            .unwrap()
            .entry(format!("backend.{phase}"))
            .or_insert(elapsed);
    }
}

fn main() -> Result<()> {
    let options = parse_options()?;
    let home = options.root.join("home");
    std::fs::create_dir_all(&home)?;
    // Set before any runtime thread exists. The server inherits these.
    std::env::set_var("HOME", &home);
    std::env::set_var("CHRO_DEV_EVENTS", "1");
    std::env::remove_var(backend_client::process::SERVER_BIN_ENV);

    let warm_profile = options.root.join("warm-profile");
    if options.warm {
        let primed = run_once(
            &options.server,
            &warm_profile,
            &options.root.join("prime-events"),
            true,
        )?;
        eprintln!("primed warm profile: {} projects", primed["projects"]);
    }
    let mut runs = Vec::with_capacity(options.runs);
    for index in 0..options.runs {
        let profile = if options.warm {
            warm_profile.clone()
        } else {
            options.root.join(format!("cold-profile-{index}"))
        };
        let events = options.root.join(format!("events-{index}"));
        let run = run_once(&options.server, &profile, &events, false)?;
        eprintln!(
            "run {index}: spawn_to_first_projects {:.1} ms",
            run["segments_ms"]["spawn_to_first_projects"]
                .as_f64()
                .unwrap_or(f64::NAN)
        );
        runs.push(run);
    }
    let summary = summarize(&runs);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "mode": if options.warm { "warm" } else { "cold" },
            "runs": runs,
            "summary_ms": summary,
            "method": "Probe clock starts immediately before the supervisor resolves and spawns the server. Backend phases use the server's process-monotonic clock anchored once to Unix time; they are mapped onto the probe clock through that anchor. Segment statistics use nearest-rank median and p95.",
        }))?
    );
    Ok(())
}

fn run_once(server: &Path, profile: &Path, events: &Path, seed: bool) -> Result<Value> {
    std::env::set_var("CHRO_GPUI_DATA_DIR", profile);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let _drivers = backend_api::test_support::install_tokio();
        launch(server, profile, events, seed).await
    })
}

async fn launch(server: &Path, profile: &Path, events: &Path, seed: bool) -> Result<Value> {
    let mut config = BackendConfig::new(profile.join("server.db"))
        .with_config_path(Some(profile.join("server-config.json")))
        .with_dev_events_dir(Some(events.to_path_buf()));
    config.binary = Some(server.to_path_buf());
    config.identity_policy = IdentityPolicy::UnverifiedTestFixture;
    let clock = Arc::new(Clock::new());
    let progress_clock = clock.clone();
    let mut process = start_with_progress(config, BackendHandle::new(), move |stage| {
        progress_clock.mark(match stage {
            BackendStartupStage::Resolving => "resolving",
            BackendStartupStage::Spawned => "spawned",
            BackendStartupStage::HealthReady => "healthy",
            BackendStartupStage::AuthenticatedReady => "authenticated",
        })
    })
    .await?;
    let client = backend_client::native_client(process.base_url());

    // The desktop session driver's first reads, in its order.
    clock.mark("first_reads_started");
    let ui_state = async {
        let result = client.get_ui_state_envelope().await;
        clock.mark("ui_state_received");
        result
    };
    let projects = async {
        let result = client.list_projects().await;
        clock.mark("projects_received");
        result
    };
    let (ui_state, projects) = tokio::join!(ui_state, projects);
    ui_state.context("first ui-state read")?;
    let mut projects = projects.context("first projects read")?;
    let mut tasks = client.subscribe_tasks(None);
    clock.mark("tasks_subscribed");
    loop {
        match tokio::time::timeout(Duration::from_secs(15), tasks.recv()).await {
            Ok(Some(StreamEvent::Snapshot(_))) => break,
            Ok(Some(_)) => continue,
            Ok(None) => bail!("task stream closed before its first snapshot"),
            Err(_) => bail!("no task snapshot within 15 s"),
        }
    }
    clock.mark("tasks_snapshot");
    drop(tasks);

    if seed && projects.is_empty() {
        let repository = profile.join("seed-repository");
        std::fs::create_dir_all(&repository)?;
        let status = ::process::std_command("git")
            .args(["init", "-q"])
            .current_dir(&repository)
            .status()
            .context("git init for the warm-profile project")?;
        if !status.success() {
            bail!("git init failed for the warm-profile project");
        }
        client
            .ensure_project(repository.to_string_lossy().into_owned())
            .await
            .context("seed one project into the warm profile")?;
        projects = client.list_projects().await?;
    }

    wait_for_backend_phase(events, "http_serving_started").await?;
    process.shutdown().await?;
    join_backend_phases(&clock, events)?;

    let points = clock.points.lock().unwrap().clone();
    let segments: BTreeMap<&str, f64> = SEGMENTS
        .iter()
        .filter_map(|(name, from, to)| Some((*name, points.get(*to)? - points.get(*from)?)))
        .collect();
    let mut ordered: Vec<(&String, &f64)> = points.iter().collect();
    ordered.sort_by(|a, b| a.1.total_cmp(b.1));
    Ok(json!({
        "projects": projects.len(),
        "points_ms": ordered.into_iter().map(|(name, value)| json!([name, value])).collect::<Vec<_>>(),
        "segments_ms": segments,
    }))
}

/// The dev-event writer flushes in batches; wait until the last startup phase
/// is on disk before stopping the server.
async fn wait_for_backend_phase(events: &Path, phase: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let needle = format!("\"phase\":\"{phase}\"");
    loop {
        if read_event_lines(events)?
            .iter()
            .any(|line| line.contains(&needle))
        {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("backend never recorded {phase} under {}", events.display());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn read_event_lines(events: &Path) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let Ok(entries) = std::fs::read_dir(events) else {
        return Ok(lines);
    };
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            lines.extend(std::fs::read_to_string(&path)?.lines().map(str::to_owned));
        }
    }
    Ok(lines)
}

fn join_backend_phases(clock: &Clock, events: &Path) -> Result<()> {
    let mut pids = std::collections::BTreeSet::new();
    for line in read_event_lines(events)? {
        let record: Value = serde_json::from_str(&line)?;
        if record["event"] != "startup_phase" {
            continue;
        }
        let props = &record["props"];
        let (Some(phase), Some(observed), Some(pid)) = (
            props["phase"].as_str(),
            props["observed_unix_ns"].as_u64(),
            props["pid"].as_u64(),
        ) else {
            bail!("malformed startup_phase event: {line}");
        };
        pids.insert(pid);
        clock.backend(phase, u128::from(observed));
    }
    // A retried spawn would interleave two processes' phases.
    if pids.len() > 1 {
        bail!("startup phases came from {} server processes", pids.len());
    }
    Ok(())
}

fn summarize(runs: &[Value]) -> Value {
    let mut summary = serde_json::Map::new();
    for (name, _, _) in SEGMENTS {
        let mut values: Vec<f64> = runs
            .iter()
            .filter_map(|run| run["segments_ms"][name].as_f64())
            .collect();
        if values.is_empty() {
            continue;
        }
        values.sort_by(f64::total_cmp);
        let rank =
            |quantile: f64| values[((quantile * values.len() as f64).ceil() as usize).max(1) - 1];
        summary.insert(
            (*name).to_owned(),
            json!({ "n": values.len(), "median": rank(0.5), "p95": rank(0.95), "max": values[values.len() - 1] }),
        );
    }
    Value::Object(summary)
}
