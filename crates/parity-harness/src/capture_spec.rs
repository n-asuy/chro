//! The capture spec (`captures.json`): which scenes the web and desktop
//! captures produce and how the suite compares them.
//!
//! The file lists scene templates once; every template is captured in each
//! theme and locale of the spec, as `<template>.<theme>.<locale>`.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::load_json;

/// The capture spec inside a fixture spec directory.
pub const CAPTURE_SPEC_FILE: &str = "captures.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CaptureSpecFile {
    /// Logical px of every scene.
    pub viewport: (u32, u32),
    pub scale: f32,
    pub themes: Vec<Theme>,
    pub locales: Vec<Locale>,
    /// Per-baseline pixel tolerance. Web run-to-run comparisons are always
    /// exact and have no setting.
    #[serde(default)]
    pub pixel_tolerance: PixelTolerance,
    /// Per-baseline geometry tolerance. Linux and web run-to-run geometry
    /// is always exact and has no setting.
    #[serde(default)]
    pub geometry_tolerance: GeometryTolerance,
    pub scenes: Vec<SceneTemplate>,
}

/// How far, per RGBA channel (0..=255), a web pixel may differ from a
/// baseline and still count as unchanged.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PixelTolerance {
    /// Against the Linux desktop capture.
    #[serde(default)]
    pub linux: u8,
}

/// How far, in logical px, an edge of a web element or surface may lie
/// from the same edge in a baseline and still count as the same layout.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GeometryTolerance {
    /// Against the macOS geometry, whose text system measures text apart
    /// from the shared one.
    #[serde(default)]
    pub mac: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Locale {
    En,
    Ja,
}

impl Theme {
    /// The name the probe snapshot reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

impl Locale {
    /// The name the probe snapshot reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ja => "ja",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneTemplate {
    /// `[a-z0-9-]+`.
    pub id: String,
    /// The client's local state when the scene opens.
    #[serde(default)]
    pub client: ClientState,
    /// The shell route opened first (`/session?...`, `/view/settings`).
    pub route: String,
    pub regions: Vec<String>,
    #[serde(default)]
    pub surfaces: Vec<String>,
    pub gate: Gate,
    #[serde(default)]
    pub renderer: Renderer,
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// Client-side state the scene starts from. It lives in the client's own
/// storage (browser storage, the desktop data directory), not in the server
/// fixture, so the capture hands it to the client before it opens.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClientState {
    /// Onboarding finished, as for every returning user.
    #[default]
    Returning,
    /// Nothing stored yet: onboarding opens.
    FirstRun,
}

/// How the suite compares a scene.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    /// Geometry against Linux and macOS, pixels against Linux.
    Pixels,
    /// Geometry only.
    Geometry,
    /// Geometry against Linux and macOS, and the two web runs must give
    /// identical frames. For scenes the Linux desktop cannot reproduce
    /// (synthetic IME composition); the manual IME checklist covers the rest.
    GeometryAndWebRepeat,
    /// Web only: the scene renders and settles; nothing is compared.
    Smoke,
}

/// The web client's GPUI backend (plan E2): WebGL2 for every gated scene,
/// WebGPU only in smoke scenes until two runs give identical pixels.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    #[default]
    Webgl,
    Webgpu,
}

impl Renderer {
    /// The value of the web client's `backend` query parameter.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webgl => "webgl",
            Self::Webgpu => "webgpu",
        }
    }
}

/// One interaction before the capture. Every step is followed by waiting
/// until the probe reports `settled` again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Open another shell route.
    Route { route: String },
    /// Press and release the primary button at the centre of a probe
    /// region, as the latest settled snapshot reports it. The region need
    /// not be one the capture requires (a palette row closes on the click).
    Click { region: String },
    /// Press a key (DOM `KeyboardEvent.key` name) with modifiers.
    Key {
        key: String,
        #[serde(default)]
        modifiers: Vec<Modifier>,
    },
    /// Insert committed text.
    Type { text: String },
    /// Show `text` as marked (uncommitted) IME text.
    ImeCompose { text: String },
    /// Commit `text` and end the composition.
    ImeCommit { text: String },
    /// Ask the server for a tool approval, as an agent's hook does.
    CreateApproval {
        task_run_id: String,
        tool_name: String,
        tool_input: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    /// The platform's command modifier: Control on Linux and Windows,
    /// Command on macOS.
    Primary,
    Shift,
    Alt,
}

/// One captured scene: a template in one theme and locale.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SceneSpec {
    /// `<template>.<theme>.<locale>`; the capture file stem.
    pub id: String,
    pub template: String,
    pub client: ClientState,
    pub theme: Theme,
    pub locale: Locale,
    /// Logical px.
    pub viewport: (u32, u32),
    pub scale: f32,
    pub route: String,
    pub regions: Vec<String>,
    pub surfaces: Vec<String>,
    pub gate: Gate,
    pub renderer: Renderer,
    pub steps: Vec<Step>,
    /// Channel tolerance of the pixel comparison against Linux.
    pub linux_channel_tolerance: u8,
    /// Edge tolerance (logical px) of the geometry comparison against macOS.
    pub mac_geometry_tolerance: f32,
}

impl CaptureSpecFile {
    /// Load `<spec>/captures.json` and check it.
    pub fn load(spec: &Path) -> Result<Self> {
        let file: Self = load_json(&spec.join(CAPTURE_SPEC_FILE))?;
        file.validate()?;
        Ok(file)
    }

    /// Every rule of the spec; all broken rules are reported together.
    pub fn validate(&self) -> Result<()> {
        let mut problems = Vec::new();
        if self.themes.is_empty() {
            problems.push("the spec lists no themes".to_string());
        }
        if self.locales.is_empty() {
            problems.push("the spec lists no locales".to_string());
        }
        if self.scenes.is_empty() {
            problems.push("the spec lists no scenes".to_string());
        }
        for (list, unique) in [
            (
                "themes",
                self.themes.iter().collect::<BTreeSet<_>>().len() == self.themes.len(),
            ),
            (
                "locales",
                self.locales.iter().collect::<BTreeSet<_>>().len() == self.locales.len(),
            ),
        ] {
            if !unique {
                problems.push(format!("the spec repeats one of its {list}"));
            }
        }
        if capture_size(self.viewport, self.scale).is_none() {
            problems.push(format!(
                "viewport {:?} at scale {} is not a whole capture size",
                self.viewport, self.scale
            ));
        }
        let mac = self.geometry_tolerance.mac;
        if !(mac.is_finite() && mac >= 0.0) {
            problems.push(format!(
                "the macOS geometry tolerance {mac} is not a distance (finite, at least 0)"
            ));
        }
        let mut seen = BTreeSet::new();
        for scene in &self.scenes {
            if !is_scene_id(&scene.id) {
                problems.push(format!("scene id {:?} is not [a-z0-9-]+", scene.id));
            }
            if !seen.insert(scene.id.as_str()) {
                problems.push(format!("duplicate scene {}", scene.id));
            }
            let routes = std::iter::once(&scene.route).chain(scene.steps.iter().filter_map(
                |step| match step {
                    Step::Route { route } => Some(route),
                    _ => None,
                },
            ));
            for route in routes {
                if !route.starts_with('/') {
                    problems.push(format!(
                        "{} opens route {route:?}, which is not absolute",
                        scene.id
                    ));
                }
            }
            if scene.regions.is_empty() {
                problems.push(format!("{} names no regions", scene.id));
            }
            for step in &scene.steps {
                // A click may target a region that is gone by capture time
                // (a palette row); the runner fails when the probe does not
                // report it at the moment of the click.
                if let Step::Click { region } = step {
                    if region.trim().is_empty() {
                        problems.push(format!("{} clicks an unnamed region", scene.id));
                    }
                }
            }
            if scene.renderer == Renderer::Webgpu && scene.gate != Gate::Smoke {
                problems.push(format!(
                    "{} renders with webgpu, which only smoke scenes may use",
                    scene.id
                ));
            }
        }
        if !problems.is_empty() {
            bail!("capture spec: {}", problems.join("; "));
        }
        Ok(())
    }

    /// The scenes to capture, template by template, then theme, then
    /// locale, in file order.
    pub fn scenes(&self) -> Vec<SceneSpec> {
        let mut scenes = Vec::new();
        for template in &self.scenes {
            for theme in &self.themes {
                for locale in &self.locales {
                    scenes.push(SceneSpec {
                        id: format!("{}.{}.{}", template.id, theme.as_str(), locale.as_str()),
                        template: template.id.clone(),
                        client: template.client,
                        theme: *theme,
                        locale: *locale,
                        viewport: self.viewport,
                        scale: self.scale,
                        route: template.route.clone(),
                        regions: template.regions.clone(),
                        surfaces: template.surfaces.clone(),
                        gate: template.gate,
                        renderer: template.renderer,
                        steps: template.steps.clone(),
                        linux_channel_tolerance: self.pixel_tolerance.linux,
                        mac_geometry_tolerance: self.geometry_tolerance.mac,
                    });
                }
            }
        }
        scenes
    }
}

impl SceneSpec {
    /// Capture pixels of the viewport at the scene's scale.
    pub fn capture_size(&self) -> Result<(u32, u32)> {
        match capture_size(self.viewport, self.scale) {
            Some(size) => Ok(size),
            None => bail!(
                "viewport {:?} at scale {} is not a whole capture size",
                self.viewport,
                self.scale
            ),
        }
    }
}

fn capture_size(viewport: (u32, u32), scale: f32) -> Option<(u32, u32)> {
    let scale = f64::from(scale);
    let device = |logical: u32| {
        let value = f64::from(logical) * scale;
        (value.is_finite() && value >= 1.0 && value.fract() == 0.0 && value <= f64::from(u32::MAX))
            .then_some(value as u32)
    };
    Some((device(viewport.0)?, device(viewport.1)?))
}

fn is_scene_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn template(id: &str) -> SceneTemplate {
        SceneTemplate {
            id: id.to_string(),
            client: ClientState::Returning,
            route: "/view/settings".to_string(),
            regions: vec!["settings-modal".to_string()],
            surfaces: Vec::new(),
            gate: Gate::Pixels,
            renderer: Renderer::Webgl,
            steps: Vec::new(),
        }
    }

    pub(crate) fn spec(scenes: Vec<SceneTemplate>) -> CaptureSpecFile {
        CaptureSpecFile {
            viewport: (8, 4),
            scale: 2.0,
            themes: vec![Theme::Light],
            locales: vec![Locale::En],
            pixel_tolerance: Default::default(),
            geometry_tolerance: Default::default(),
            scenes,
        }
    }

    fn problems(spec: &CaptureSpecFile) -> String {
        format!("{:#}", spec.validate().unwrap_err())
    }

    #[test]
    fn templates_expand_over_themes_then_locales() {
        let mut spec = spec(vec![template("settings"), template("onboarding")]);
        spec.themes = vec![Theme::Light, Theme::Dark];
        spec.locales = vec![Locale::En, Locale::Ja];
        spec.validate().unwrap();
        let ids: Vec<String> = spec.scenes().into_iter().map(|scene| scene.id).collect();
        assert_eq!(
            ids,
            vec![
                "settings.light.en",
                "settings.light.ja",
                "settings.dark.en",
                "settings.dark.ja",
                "onboarding.light.en",
                "onboarding.light.ja",
                "onboarding.dark.en",
                "onboarding.dark.ja",
            ]
        );
        let scene = &spec.scenes()[3];
        assert_eq!(scene.template, "settings");
        assert_eq!((scene.theme, scene.locale), (Theme::Dark, Locale::Ja));
        assert_eq!(scene.viewport, (8, 4));
        assert_eq!(scene.capture_size().unwrap(), (16, 8));
    }

    #[test]
    fn the_file_format_is_strict() {
        let json = r#"{
            "viewport": [1440, 900], "scale": 2.0,
            "themes": ["light"], "locales": ["ja"],
            "scenes": [{
                "id": "prompt", "route": "/view/settings",
                "regions": ["composer"], "gate": "pixels",
                "steps": [
                    { "action": "click", "region": "composer" },
                    { "action": "key", "key": "a", "modifiers": ["primary"] },
                    { "action": "ime_compose", "text": "にほんご" }
                ]
            }]
        }"#;
        let spec: CaptureSpecFile = serde_json::from_str(json).unwrap();
        assert_eq!(spec.scenes[0].client, ClientState::Returning);
        assert_eq!(spec.scenes[0].renderer, Renderer::Webgl);
        assert_eq!(
            spec.scenes[0].steps[1],
            Step::Key {
                key: "a".to_string(),
                modifiers: vec![Modifier::Primary]
            }
        );
        let unknown = json.replace(r#""gate": "pixels","#, r#""gate": "pixels", "mask": [],"#);
        assert!(serde_json::from_str::<CaptureSpecFile>(&unknown).is_err());
    }

    #[test]
    fn ids_routes_and_lists_are_checked() {
        let mut bad_id = template("Settings Page");
        bad_id.route = "view/settings".to_string();
        let duplicate = template("settings");
        let mut spec = spec(vec![bad_id, duplicate.clone(), duplicate]);
        spec.themes.clear();
        let message = problems(&spec);
        assert!(message.contains("scene id \"Settings Page\""), "{message}");
        assert!(message.contains("route \"view/settings\""), "{message}");
        assert!(message.contains("duplicate scene settings"), "{message}");
        assert!(message.contains("no themes"), "{message}");
    }

    #[test]
    fn clicks_may_target_regions_that_are_gone_at_capture() {
        // A palette row is clicked and closes with the palette: it is a
        // click target, not a region the capture requires.
        let mut scene = template("browser-stream");
        scene.steps = vec![
            Step::Key {
                key: "k".to_string(),
                modifiers: vec![Modifier::Primary],
            },
            Step::Click {
                region: "browser-stream-toggle".to_string(),
            },
        ];
        spec(vec![scene.clone()]).validate().unwrap();

        scene.steps = vec![Step::Click {
            region: " ".to_string(),
        }];
        assert!(problems(&spec(vec![scene])).contains("clicks an unnamed region"));
    }

    #[test]
    fn webgpu_is_only_for_smoke_scenes_and_smoke_scenes_are_web_only() {
        let mut gated = template("session");
        gated.renderer = Renderer::Webgpu;
        assert!(problems(&spec(vec![gated])).contains("session renders with webgpu"));

        let mut smoke = template("smoke");
        smoke.gate = Gate::Smoke;
        smoke.renderer = Renderer::Webgpu;
        spec(vec![smoke]).validate().unwrap();
    }

    #[test]
    fn the_capture_size_must_be_whole_pixels() {
        let mut spec = spec(vec![template("settings")]);
        spec.scale = 1.5;
        spec.viewport = (7, 4);
        assert!(problems(&spec).contains("not a whole capture size"));
    }

    #[test]
    fn a_geometry_tolerance_is_a_finite_distance_and_names_only_mac() {
        for mac in [-0.01, f32::NAN, f32::INFINITY] {
            let mut spec = spec(vec![template("settings")]);
            spec.geometry_tolerance = GeometryTolerance { mac };
            assert!(
                problems(&spec).contains("geometry tolerance"),
                "{mac} was accepted"
            );
        }
        let parsed: Result<GeometryTolerance, _> =
            serde_json::from_value(serde_json::json!({ "linux": 0.05 }));
        assert!(parsed.is_err(), "Linux geometry has no tolerance");
        let parsed: GeometryTolerance =
            serde_json::from_value(serde_json::json!({ "mac": 0.05 })).unwrap();
        assert_eq!(parsed, GeometryTolerance { mac: 0.05 });
    }

    #[test]
    fn the_checked_in_capture_spec_is_valid() {
        let spec = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/20261204-web-parity");
        let file = CaptureSpecFile::load(&spec).unwrap();
        assert_eq!(file.viewport, (1440, 900));
        assert_eq!(file.scale, 2.0);
        assert_eq!(file.themes, vec![Theme::Light, Theme::Dark]);
        assert_eq!(file.locales, vec![Locale::En, Locale::Ja]);
        // User decision 2026-12-05: up to 3 of 255 per channel against Linux.
        assert_eq!(file.pixel_tolerance, PixelTolerance { linux: 3 });
        // User decision 2026-12-05: up to 0.05 logical px per edge against
        // the macOS geometry.
        assert_eq!(file.geometry_tolerance, GeometryTolerance { mac: 0.05 });
        assert!(file
            .scenes()
            .iter()
            .all(|scene| scene.mac_geometry_tolerance == 0.05));
        assert!(file
            .scenes()
            .iter()
            .all(|scene| scene.capture_size().unwrap() == (2880, 1800)));
    }
}
