//! Producing the captures the web suite compares: the scene runner shared by
//! the web and desktop captures, and the isolated server they run against.
//!
//! A scene is captured by opening its route, then for every step performing
//! it and waiting until the probe reports `settled`, then writing the probe
//! snapshot as `<scene>.json` and the frame as `<scene>.png` (a target that
//! records geometry only writes no frame). The runner is
//! written against [`CaptureTarget`] (the client under test) and
//! [`SceneServer`] (state that lives in the server), so the same sequence
//! drives a browser and a desktop window.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::capture_spec::{ClientState, Locale, Modifier, SceneSpec, Step, Theme};
use crate::web_suite::{
    compare_scene_state, poll_until, PollClock, ProbeSnapshot, SettlePolicy, SettleTimeout,
};
use crate::write_pretty_json;

/// The client a scene is captured from.
pub trait CaptureTarget {
    /// Load the scene's first route afresh at its viewport and scale, with
    /// the client config `config`.
    fn open(&mut self, scene: &SceneSpec, config: &ClientParityConfig) -> Result<()>;
    /// Move the loaded client to another route.
    fn route(&mut self, route: &str) -> Result<()>;
    fn snapshot(&mut self) -> Result<ProbeSnapshot>;
    /// Click with the primary button at logical px.
    fn click(&mut self, x: f32, y: f32) -> Result<()>;
    fn key(&mut self, key: &str, modifiers: &[Modifier]) -> Result<()>;
    fn type_text(&mut self, text: &str) -> Result<()>;
    fn ime_compose(&mut self, text: &str) -> Result<()>;
    fn ime_commit(&mut self, text: &str) -> Result<()>;
    /// PNG of the viewport at the scene's scale; `None` from a target that
    /// records geometry only (the macOS desktop: the suite compares macOS
    /// geometry, never its pixels).
    fn screenshot(&mut self) -> Result<Option<Vec<u8>>>;
    /// End the scene: the client stops using the profile.
    fn close(&mut self) -> Result<()>;
}

/// Scene state that lives in the server the client talks to.
pub trait SceneServer {
    fn apply_appearance(&mut self, theme: Theme, locale: Locale) -> Result<()>;
    /// Store the UI state the client starts from (it lives in the server).
    fn apply_ui_state(
        &mut self,
        ui_state: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<()>;
    fn create_approval(
        &mut self,
        task_run_id: &str,
        tool_name: &str,
        tool_input: &serde_json::Value,
    ) -> Result<()>;
}

/// What a client built with the `parity-probe` feature is handed before it
/// opens a scene; without it the client is not probed. The web page reads it
/// from `window.__chroParityConfig` (set before any page script runs), the
/// desktop app from `parity-config.json` in its data directory. It freezes
/// what the frame depends on that is not in the server fixture.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ClientParityConfig {
    /// Reported back as the snapshot's `fixture_revision`.
    pub fixture_revision: String,
    /// The host clock's wall time, frozen; the monotonic tick stays at 0.
    pub unix_millis: i64,
    /// IANA zone the host reports.
    pub timezone: String,
    /// The host environment's locale.
    pub locale: String,
    /// UI state the client stores before the shell opens.
    pub ui_state: serde_json::Map<String, serde_json::Value>,
    /// The scene's viewport in logical px; the desktop app opens its
    /// window's content at this size.
    pub viewport: (f32, f32),
}

/// The time zone every capture runs in.
pub const CAPTURE_TIMEZONE: &str = "UTC";

/// What every scene of a run shares: the materialized fixture.
#[derive(Debug, Clone)]
pub struct SceneContext {
    pub fixture_revision: String,
    /// The fixture's frozen time, `YYYY-MM-DDTHH:MM:SSZ`.
    pub fixture_clock: String,
    pub projects: Vec<crate::fixture::LayoutProject>,
}

/// The client config for `scene` in `context`.
pub fn client_parity_config(
    scene: &SceneSpec,
    context: &SceneContext,
) -> Result<ClientParityConfig> {
    Ok(ClientParityConfig {
        fixture_revision: context.fixture_revision.clone(),
        unix_millis: crate::fixture::clock_unix_millis(&context.fixture_clock)?,
        timezone: CAPTURE_TIMEZONE.to_string(),
        locale: scene.locale.as_str().to_string(),
        ui_state: client_ui_state(scene, &context.projects),
        viewport: (scene.viewport.0 as f32, scene.viewport.1 as f32),
    })
}

/// The UI state key of the projects the sidebar lists (`chro.openProjectTabs`).
pub const OPEN_PROJECTS_KEY: &str = "chro.openProjectTabs";

/// The UI state a scene starts from: a returning user finished onboarding
/// and has the fixture's projects open in the sidebar; a first run has
/// neither. Both are explicit, because the state is stored on the server the
/// scenes share and a later scene must not inherit an earlier one's.
pub fn client_ui_state(
    scene: &SceneSpec,
    projects: &[crate::fixture::LayoutProject],
) -> serde_json::Map<String, serde_json::Value> {
    let (complete, open) = match scene.client {
        ClientState::Returning => (
            true,
            projects
                .iter()
                .map(|project| {
                    serde_json::json!({
                        "id": project.id,
                        "slug": project.slug,
                        "name": project.name,
                        // Paths differ between profiles; the sidebar does
                        // not need one to list the project.
                        "workspacePath": null,
                    })
                })
                .collect(),
        ),
        ClientState::FirstRun => (false, Vec::new()),
    };
    serde_json::Map::from_iter([
        (
            crate::server::ONBOARDING_COMPLETE_KEY.to_string(),
            serde_json::Value::Bool(complete),
        ),
        (
            OPEN_PROJECTS_KEY.to_string(),
            serde_json::Value::Array(open),
        ),
    ])
}

/// Which probe samples can speak for the window after an action. A client
/// samples one at a time and numbers each sample when it starts, so the
/// first sample started after an action is numbered at least two above the
/// last one read before it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SampleGate {
    last_read: Option<u64>,
    required: u64,
}

impl SampleGate {
    /// An action happened after the last accepted sample.
    pub fn action(&mut self) {
        self.required = self.last_read.map_or(0, |sample| sample + 2);
    }

    /// Whether `sample` can speak for the window; an accepted sample is the
    /// reference for the next action.
    pub fn accept(&mut self, sample: u64) -> bool {
        if sample < self.required {
            return false;
        }
        self.last_read = Some(sample);
        true
    }
}

/// Capture one scene into `out` as `<scene>.png` and `<scene>.json`, and
/// close the client whether or not the capture succeeded.
pub fn capture_scene(
    scene: &SceneSpec,
    context: &SceneContext,
    target: &mut impl CaptureTarget,
    server: &mut impl SceneServer,
    clock: &mut impl PollClock,
    settle: SettlePolicy,
    out: &Path,
) -> Result<ProbeSnapshot> {
    let captured = capture_open_scene(scene, context, target, server, clock, settle, out);
    let closed = target.close().context("close the client");
    let snapshot = captured?;
    closed?;
    Ok(snapshot)
}

fn capture_open_scene(
    scene: &SceneSpec,
    context: &SceneContext,
    target: &mut impl CaptureTarget,
    server: &mut impl SceneServer,
    clock: &mut impl PollClock,
    settle: SettlePolicy,
    out: &Path,
) -> Result<ProbeSnapshot> {
    server
        .apply_appearance(scene.theme, scene.locale)
        .context("apply the scene's theme and locale")?;
    let config = client_parity_config(scene, context)?;
    server
        .apply_ui_state(&config.ui_state)
        .context("store the scene's UI state")?;
    target.open(scene, &config).context("open the scene")?;
    let last = scene.steps.len();
    // The scene's own state, after its last step, is the first settled
    // sample that shows every named region: what a server step (an
    // approval) brings reaches the client after it went quiet.
    let regions_at = |done: usize| -> &[String] {
        if done == last {
            &scene.regions
        } else {
            &[]
        }
    };
    let mut current = settled(
        scene,
        target,
        clock,
        settle,
        out,
        "after opening",
        regions_at(0),
    )?;
    for (index, step) in scene.steps.iter().enumerate() {
        perform(step, &current, target, server)
            .with_context(|| format!("step {} ({step:?})", index + 1))?;
        current = settled(
            scene,
            target,
            clock,
            settle,
            out,
            &format!("after step {}", index + 1),
            regions_at(index + 1),
        )?;
    }

    let state = compare_scene_state(scene, &current);
    if !state.is_empty() {
        let described: Vec<String> = state
            .iter()
            .map(|mismatch| {
                format!(
                    "{}: wanted {}, found {}",
                    mismatch.subject, mismatch.baseline, mismatch.candidate
                )
            })
            .collect();
        let png = target.screenshot().ok().flatten();
        return Err(reject(
            scene,
            &current,
            png.as_deref(),
            out,
            format!("the client shows another scene: {}", described.join("; ")),
        ));
    }
    for region in &scene.regions {
        if !current.elements.iter().any(|element| element.id == *region) {
            let png = target.screenshot().ok().flatten();
            return Err(reject(
                scene,
                &current,
                png.as_deref(),
                out,
                format!("the probe reports no named region {region}"),
            ));
        }
    }

    let png = target.screenshot().context("take the screenshot")?;
    if let Some(png) = &png {
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .context("decode the screenshot as PNG")?;
        let expected = scene.capture_size()?;
        if (image.width(), image.height()) != expected {
            return Err(reject(
                scene,
                &current,
                Some(png),
                out,
                format!(
                    "the screenshot is {}x{}, expected {}x{}",
                    image.width(),
                    image.height(),
                    expected.0,
                    expected.1
                ),
            ));
        }
    }
    std::fs::create_dir_all(out).with_context(|| format!("create {}", out.display()))?;
    if let Some(png) = &png {
        let png_path = out.join(format!("{}.png", scene.id));
        std::fs::write(&png_path, png).with_context(|| format!("write {}", png_path.display()))?;
    }
    write_pretty_json(&out.join(format!("{}.json", scene.id)), &current)?;
    Ok(current)
}

/// The first settled snapshot that shows `regions`; when the client never
/// settles, its last sample and frame are kept as the scene's rejected
/// capture. A client that settled without a region returns its last
/// settled sample, and the caller reports the missing region.
fn settled(
    scene: &SceneSpec,
    target: &mut impl CaptureTarget,
    clock: &mut impl PollClock,
    settle: SettlePolicy,
    out: &Path,
    when: &str,
    regions: &[String],
) -> Result<ProbeSnapshot> {
    let shows_regions = |snapshot: &ProbeSnapshot| {
        regions.iter().all(|region| {
            snapshot
                .elements
                .iter()
                .any(|element| element.id == *region)
        })
    };
    let accept = |snapshot: &ProbeSnapshot| snapshot.settled && shows_regions(snapshot);
    match poll_until(clock, settle, || target.snapshot(), accept) {
        Ok(snapshot) => Ok(snapshot),
        Err(error) => match error.downcast_ref::<SettleTimeout>() {
            Some(timeout) if timeout.last.settled => Ok(timeout.last.clone()),
            Some(timeout) => {
                let last = timeout.last.clone();
                let png = target.screenshot().ok().flatten();
                Err(reject(
                    scene,
                    &last,
                    png.as_deref(),
                    out,
                    format!("{when}: {error:#}"),
                ))
            }
            None => Err(error.context(when.to_string())),
        },
    }
}

/// Keep what the client showed for a rejected capture as
/// `<scene>.rejected.json` and `<scene>.rejected.png`, names the suite never
/// reads, and return the reason as the error.
fn reject(
    scene: &SceneSpec,
    snapshot: &ProbeSnapshot,
    png: Option<&[u8]>,
    out: &Path,
    reason: String,
) -> anyhow::Error {
    let kept = std::fs::create_dir_all(out)
        .map_err(anyhow::Error::from)
        .and_then(|()| {
            write_pretty_json(&out.join(format!("{}.rejected.json", scene.id)), snapshot)
        })
        .and_then(|()| match png {
            Some(png) => std::fs::write(out.join(format!("{}.rejected.png", scene.id)), png)
                .map_err(anyhow::Error::from),
            None => Ok(()),
        });
    match kept {
        Ok(()) => anyhow::anyhow!("{reason} (kept as {}.rejected.*)", scene.id),
        Err(error) => anyhow::anyhow!("{reason} (keeping the rejected capture failed: {error:#})"),
    }
}

fn perform(
    step: &Step,
    current: &ProbeSnapshot,
    target: &mut impl CaptureTarget,
    server: &mut impl SceneServer,
) -> Result<()> {
    match step {
        Step::Route { route } => target.route(route),
        Step::Click { region } => {
            let Some(element) = current
                .elements
                .iter()
                .find(|element| element.id == *region)
            else {
                bail!("the probe reports no bounds for region {region}");
            };
            let [x, y, width, height] = element.bounds;
            target.click(x + width / 2.0, y + height / 2.0)
        }
        Step::Key { key, modifiers } => target.key(key, modifiers),
        Step::Type { text } => target.type_text(text),
        Step::ImeCompose { text } => target.ime_compose(text),
        Step::ImeCommit { text } => target.ime_commit(text),
        Step::CreateApproval {
            task_run_id,
            tool_name,
            tool_input,
        } => server.create_approval(task_run_id, tool_name, tool_input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_spec::{CaptureSpecFile, Gate, Renderer, SceneTemplate};
    use crate::web_suite::{ProbeElement, ProbeSurface};
    use std::collections::VecDeque;
    use std::time::Duration;

    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Open(String),
        Route(String),
        Snapshot,
        Click(f32, f32),
        Key(String, Vec<Modifier>),
        Type(String),
        Compose(String),
        Commit(String),
        Screenshot,
        Close,
        Appearance(Theme, Locale),
        UiState(serde_json::Map<String, serde_json::Value>),
        Approval(String, String),
    }

    struct FakeClient {
        calls: Vec<Call>,
        /// Snapshots handed out in order; the last one repeats.
        snapshots: VecDeque<ProbeSnapshot>,
        /// `None`: a target that records geometry only.
        png: Option<Vec<u8>>,
    }

    impl FakeClient {
        fn snapshot_reads(&self) -> usize {
            self.calls
                .iter()
                .filter(|call| **call == Call::Snapshot)
                .count()
        }
    }

    impl CaptureTarget for FakeClient {
        fn open(&mut self, scene: &SceneSpec, _config: &ClientParityConfig) -> Result<()> {
            self.calls.push(Call::Open(scene.route.clone()));
            Ok(())
        }
        fn route(&mut self, route: &str) -> Result<()> {
            self.calls.push(Call::Route(route.to_string()));
            Ok(())
        }
        fn snapshot(&mut self) -> Result<ProbeSnapshot> {
            self.calls.push(Call::Snapshot);
            if self.snapshots.len() > 1 {
                Ok(self.snapshots.pop_front().unwrap())
            } else {
                Ok(self.snapshots.front().unwrap().clone())
            }
        }
        fn click(&mut self, x: f32, y: f32) -> Result<()> {
            self.calls.push(Call::Click(x, y));
            Ok(())
        }
        fn key(&mut self, key: &str, modifiers: &[Modifier]) -> Result<()> {
            self.calls
                .push(Call::Key(key.to_string(), modifiers.to_vec()));
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> Result<()> {
            self.calls.push(Call::Type(text.to_string()));
            Ok(())
        }
        fn ime_compose(&mut self, text: &str) -> Result<()> {
            self.calls.push(Call::Compose(text.to_string()));
            Ok(())
        }
        fn ime_commit(&mut self, text: &str) -> Result<()> {
            self.calls.push(Call::Commit(text.to_string()));
            Ok(())
        }
        fn screenshot(&mut self) -> Result<Option<Vec<u8>>> {
            self.calls.push(Call::Screenshot);
            Ok(self.png.clone())
        }
        fn close(&mut self) -> Result<()> {
            self.calls.push(Call::Close);
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeServer {
        calls: Vec<Call>,
    }

    impl SceneServer for FakeServer {
        fn apply_appearance(&mut self, theme: Theme, locale: Locale) -> Result<()> {
            self.calls.push(Call::Appearance(theme, locale));
            Ok(())
        }
        fn apply_ui_state(
            &mut self,
            ui_state: &serde_json::Map<String, serde_json::Value>,
        ) -> Result<()> {
            self.calls.push(Call::UiState(ui_state.clone()));
            Ok(())
        }
        fn create_approval(
            &mut self,
            task_run_id: &str,
            tool_name: &str,
            _tool_input: &serde_json::Value,
        ) -> Result<()> {
            self.calls.push(Call::Approval(
                task_run_id.to_string(),
                tool_name.to_string(),
            ));
            Ok(())
        }
    }

    struct StepClock {
        now: Duration,
    }

    impl PollClock for StepClock {
        fn now(&self) -> Duration {
            self.now
        }
        fn sleep(&mut self, duration: Duration) {
            self.now += duration;
        }
    }

    const SETTLE: SettlePolicy = SettlePolicy {
        timeout: Duration::from_millis(500),
        interval: Duration::from_millis(100),
    };

    fn scene(steps: Vec<Step>) -> SceneSpec {
        CaptureSpecFile {
            viewport: (8, 4),
            scale: 2.0,
            themes: vec![Theme::Dark],
            locales: vec![Locale::Ja],
            pixel_tolerance: Default::default(),
            geometry_tolerance: Default::default(),
            scenes: vec![SceneTemplate {
                id: "prompt".to_string(),
                client: crate::capture_spec::ClientState::Returning,
                route: "/session?project=p&task=t".to_string(),
                regions: vec!["composer".to_string()],
                surfaces: Vec::new(),
                gate: Gate::Pixels,
                renderer: Renderer::Webgl,
                steps,
            }],
        }
        .scenes()
        .remove(0)
    }

    fn snapshot(settled: bool, tick_us: u64) -> ProbeSnapshot {
        ProbeSnapshot {
            fixture_revision: "fixture-1".to_string(),
            binary: "web-build".to_string(),
            platform: "web".to_string(),
            theme: "dark".to_string(),
            locale: "ja".to_string(),
            viewport: (8.0, 4.0),
            scale: 2.0,
            tick_us,
            settled,
            elements: vec![ProbeElement {
                id: "composer".to_string(),
                bounds: [2.0, 1.0, 4.0, 2.0],
            }],
            surfaces: Vec::<ProbeSurface>::new(),
            sample: tick_us,
            extra: serde_json::Map::new(),
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(width, height, image::Rgba([1, 2, 3, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn client(snapshots: Vec<ProbeSnapshot>) -> FakeClient {
        FakeClient {
            calls: Vec::new(),
            snapshots: snapshots.into(),
            png: Some(png(16, 8)),
        }
    }

    fn clock() -> StepClock {
        StepClock {
            now: Duration::from_secs(1),
        }
    }

    #[test]
    fn a_scene_settles_after_opening_and_after_every_step() {
        let scene = scene(vec![
            Step::Click {
                region: "composer".to_string(),
            },
            Step::Type {
                text: "hello".to_string(),
            },
            Step::Key {
                key: "a".to_string(),
                modifiers: vec![Modifier::Primary],
            },
            Step::Route {
                route: "/view/settings".to_string(),
            },
            Step::ImeCompose {
                text: "にほんご".to_string(),
            },
            Step::ImeCommit {
                text: "日本語".to_string(),
            },
            Step::CreateApproval {
                task_run_id: "run-1".to_string(),
                tool_name: "Bash".to_string(),
                tool_input: serde_json::json!({ "command": "git status" }),
            },
        ]);
        // Opening needs two reads before it settles; every step settles at once.
        let mut target = client(vec![snapshot(false, 1), snapshot(true, 2)]);
        let mut server = FakeServer::default();
        let out = tempfile::tempdir().unwrap();
        let captured = capture_scene(
            &scene,
            &context(),
            &mut target,
            &mut server,
            &mut clock(),
            SETTLE,
            out.path(),
        )
        .unwrap();
        assert_eq!(captured.tick_us, 2);

        let actions: Vec<Call> = target
            .calls
            .iter()
            .filter(|call| **call != Call::Snapshot)
            .cloned()
            .collect();
        assert_eq!(
            actions,
            vec![
                Call::Open("/session?project=p&task=t".to_string()),
                Call::Click(4.0, 2.0),
                Call::Type("hello".to_string()),
                Call::Key("a".to_string(), vec![Modifier::Primary]),
                Call::Route("/view/settings".to_string()),
                Call::Compose("にほんご".to_string()),
                Call::Commit("日本語".to_string()),
                Call::Screenshot,
                Call::Close,
            ]
        );
        // Two reads to settle after opening, one after each of the 7 steps.
        assert_eq!(target.snapshot_reads(), 2 + 7);
        assert_eq!(
            server.calls,
            vec![
                Call::Appearance(Theme::Dark, Locale::Ja),
                Call::UiState(client_ui_state(&scene, &context().projects)),
                Call::Approval("run-1".to_string(), "Bash".to_string()),
            ]
        );

        let written: ProbeSnapshot =
            crate::load_json(&out.path().join("prompt.dark.ja.json")).unwrap();
        assert_eq!(written, captured);
        assert_eq!(
            std::fs::read(out.path().join("prompt.dark.ja.png")).unwrap(),
            png(16, 8)
        );
    }

    #[test]
    fn a_geometry_only_target_writes_the_snapshot_and_no_frame() {
        let mut target = client(vec![snapshot(true, 2)]);
        target.png = None;
        let out = tempfile::tempdir().unwrap();
        let captured = capture_scene(
            &scene(Vec::new()),
            &context(),
            &mut target,
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            out.path(),
        )
        .unwrap();
        let written: ProbeSnapshot =
            crate::load_json(&out.path().join("prompt.dark.ja.json")).unwrap();
        assert_eq!(written, captured);
        assert!(!out.path().join("prompt.dark.ja.png").exists());
    }

    #[test]
    fn a_scene_that_never_settles_keeps_only_rejected_evidence() {
        let mut target = client(vec![snapshot(false, 1)]);
        let out = tempfile::tempdir().unwrap();
        let error = capture_scene(
            &scene(Vec::new()),
            &context(),
            &mut target,
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            out.path(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("not settled"), "{error:#}");
        let mut written: Vec<String> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        written.sort();
        assert_eq!(
            written,
            vec![
                "prompt.dark.ja.rejected.json",
                "prompt.dark.ja.rejected.png"
            ]
        );
        let kept: ProbeSnapshot =
            crate::load_json(&out.path().join("prompt.dark.ja.rejected.json")).unwrap();
        assert!(!kept.settled, "the last unsettled sample is kept");
        assert_eq!(target.calls.last(), Some(&Call::Close));
    }

    #[test]
    fn a_click_on_a_region_the_probe_does_not_report_fails() {
        let mut settled = snapshot(true, 1);
        settled.elements.clear();
        let mut target = client(vec![settled]);
        let error = capture_scene(
            &scene(vec![Step::Click {
                region: "composer".to_string(),
            }]),
            &context(),
            &mut target,
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            tempfile::tempdir().unwrap().path(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("composer"), "{error:#}");
    }

    #[test]
    fn a_capture_of_another_scene_state_or_size_fails() {
        let mut light = snapshot(true, 1);
        light.theme = "light".to_string();
        let out = tempfile::tempdir().unwrap();
        let error = capture_scene(
            &scene(Vec::new()),
            &context(),
            &mut client(vec![light.clone()]),
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            out.path(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("scene theme"), "{error:#}");
        // What the client showed is kept under names the suite never reads.
        let mut written: Vec<String> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        written.sort();
        assert_eq!(
            written,
            vec![
                "prompt.dark.ja.rejected.json",
                "prompt.dark.ja.rejected.png"
            ]
        );
        let kept: ProbeSnapshot =
            crate::load_json(&out.path().join("prompt.dark.ja.rejected.json")).unwrap();
        assert_eq!(kept, light);

        let mut small = client(vec![snapshot(true, 1)]);
        small.png = Some(png(8, 4));
        let error = capture_scene(
            &scene(Vec::new()),
            &context(),
            &mut small,
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            tempfile::tempdir().unwrap().path(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("8x4"), "{error:#}");
    }

    #[test]
    fn the_last_state_waits_for_the_regions_a_server_step_brings() {
        // An approval created on the server reaches the client some samples
        // after the client went quiet: the scene's state is the first
        // settled sample that shows every named region.
        let mut scene = scene(vec![Step::CreateApproval {
            task_run_id: "run-1".to_string(),
            tool_name: "Bash".to_string(),
            tool_input: serde_json::json!({ "command": "git status" }),
        }]);
        scene.regions.push("approval-card".to_string());
        let mut with_card = snapshot(true, 4);
        with_card.elements.push(ProbeElement {
            id: "approval-card".to_string(),
            bounds: [2.0, 0.0, 4.0, 1.0],
        });
        let mut target = client(vec![
            snapshot(true, 1),
            snapshot(true, 2),
            snapshot(true, 3),
            with_card,
        ]);
        let captured = capture_scene(
            &scene,
            &context(),
            &mut target,
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            tempfile::tempdir().unwrap().path(),
        )
        .unwrap();
        assert_eq!(captured.tick_us, 4);
    }

    #[test]
    fn a_scene_whose_probe_misses_a_named_region_fails() {
        let mut settled = snapshot(true, 1);
        settled.elements.clear();
        let error = capture_scene(
            &scene(Vec::new()),
            &context(),
            &mut client(vec![settled]),
            &mut FakeServer::default(),
            &mut clock(),
            SETTLE,
            tempfile::tempdir().unwrap().path(),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("named region composer"),
            "{error:#}"
        );
    }

    fn context() -> SceneContext {
        SceneContext {
            fixture_revision: "rev".to_string(),
            fixture_clock: "2026-12-04T09:00:00Z".to_string(),
            projects: vec![crate::fixture::LayoutProject {
                id: "p".to_string(),
                slug: None,
                name: "P".to_string(),
            }],
        }
    }

    #[test]
    fn the_client_config_freezes_clock_zone_and_locale() {
        let scene = scene(Vec::new());
        let config = client_parity_config(&scene, &context()).unwrap();
        assert_eq!(
            config,
            ClientParityConfig {
                fixture_revision: "rev".to_string(),
                unix_millis: 1_796_374_800_000,
                timezone: "UTC".to_string(),
                locale: "ja".to_string(),
                ui_state: client_ui_state(&scene, &context().projects),
                viewport: (8.0, 4.0),
            }
        );
        let mut broken = context();
        broken.fixture_clock = "yesterday".to_string();
        assert!(client_parity_config(&scene, &broken).is_err());
    }

    #[test]
    fn returning_users_have_the_fixture_projects_open_and_first_runs_nothing() {
        let projects = vec![crate::fixture::LayoutProject {
            id: "p".to_string(),
            slug: Some("greeting-service".to_string()),
            name: "Greeting service".to_string(),
        }];
        let returning = scene(Vec::new());
        assert_eq!(
            serde_json::Value::Object(client_ui_state(&returning, &projects)),
            serde_json::json!({
                "chro:onboarding:v1:complete": true,
                "chro.openProjectTabs": [
                    { "id": "p", "slug": "greeting-service", "name": "Greeting service",
                      "workspacePath": null }
                ]
            })
        );
        let mut first_run = returning;
        first_run.client = ClientState::FirstRun;
        assert_eq!(
            serde_json::Value::Object(client_ui_state(&first_run, &projects)),
            serde_json::json!({
                "chro:onboarding:v1:complete": false,
                "chro.openProjectTabs": []
            })
        );
    }

    #[test]
    fn after_an_action_only_a_sample_started_later_counts() {
        let mut gate = SampleGate::default();
        assert!(gate.accept(7), "nothing happened yet");
        gate.action();
        assert!(!gate.accept(7), "the same sample");
        assert!(!gate.accept(8), "may have started before the action");
        assert!(gate.accept(9));
        assert!(gate.accept(10), "no action since");
    }
}
