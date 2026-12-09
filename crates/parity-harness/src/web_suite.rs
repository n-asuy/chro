//! Comparator and known-difference ledger of the web parity suite.
//!
//! The suite compares web captures with desktop captures of the same fixture:
//!
//! - Geometry: the probe snapshots' named element bounds and surface layout
//!   bounds must be exactly equal (logical px) to the Linux snapshot, and
//!   to the macOS snapshot within the spec's macOS edge tolerance (its text
//!   system measures text apart from the shared one); surface visible
//!   regions are compared where both platforms show native views (macOS and
//!   web). Two web runs must agree exactly.
//! - Pixels: [`crate::diff_pixels`] against the Linux capture, within the
//!   spec's Linux channel tolerance.
//!   A changed pixel is accepted only inside a declared surface's visible
//!   region (surfaces are web DOM, so they have no Linux pixel baseline) or
//!   inside a region of an approved ledger entry. There are no other masks.
//! - Surfaces: two web runs must be pixel-identical inside the declared
//!   surfaces' visible regions.
//!
//! Ledger rules: every entry names its cause and the artifacts that prove it;
//! an entry explains pixels only once the user's approval is recorded in it,
//! and the approval records the extent it covers, so an entry can shrink but
//! never grow past what was approved.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::capture_spec::{CaptureSpecFile, Gate, SceneSpec};
use crate::{
    diff_pixels, load_capture, load_json, save_capture_image, PixelDiff, VisualDiffReport,
    VisualDiffThresholds,
};

pub const LEDGER_SCHEMA_VERSION: u32 = 1;
pub const REPORT_SCHEMA_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Probe snapshot
// ---------------------------------------------------------------------------

/// The portable probe snapshot (plan E5) as written by the desktop file sink
/// and returned by the web page's `__chroParity.snapshot()`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeSnapshot {
    pub fixture_revision: String,
    pub binary: String,
    pub platform: String,
    pub theme: String,
    pub locale: String,
    /// Logical px.
    pub viewport: (f32, f32),
    pub scale: f32,
    pub tick_us: u64,
    pub settled: bool,
    /// The sample's number in its window, from 1, given when it starts.
    #[serde(default)]
    pub sample: u64,
    pub elements: Vec<ProbeElement>,
    pub surfaces: Vec<ProbeSurface>,
    /// Fields the suite does not compare (the focused element, input
    /// text), kept so a written snapshot is the one the client reported.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeElement {
    pub id: String,
    /// `[x, y, width, height]` in logical px.
    pub bounds: [f32; 4],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeSurface {
    pub id: String,
    /// `[x, y, width, height]` in logical px.
    pub bounds: [f32; 4],
    /// Disjoint visible parts of the surface in logical px, where the
    /// platform shows it as a native view; `None` where it draws a fallback
    /// panel instead (Linux).
    #[serde(default)]
    pub visible: Option<Vec<[f32; 4]>>,
}

/// A rectangle in capture pixels (device px).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeviceRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl DeviceRect {
    fn right(&self) -> u64 {
        u64::from(self.x) + u64::from(self.width)
    }

    fn bottom(&self) -> u64 {
        u64::from(self.y) + u64::from(self.height)
    }

    pub fn contains_point(&self, x: u32, y: u32) -> bool {
        x >= self.x && u64::from(x) < self.right() && y >= self.y && u64::from(y) < self.bottom()
    }

    pub fn contains_rect(&self, other: &DeviceRect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// The smallest device rectangle that covers logical `bounds` at
    /// `scale`, clipped to the capture. Rounding outward keeps a surface's
    /// partially covered edge pixels inside it.
    pub fn covering(bounds: [f32; 4], scale: f32, capture: (u32, u32)) -> Result<Self> {
        let [x, y, width, height] = bounds;
        if !bounds.iter().all(|value| value.is_finite())
            || width < 0.0
            || height < 0.0
            || !scale.is_finite()
            || scale <= 0.0
        {
            bail!("bounds {bounds:?} at scale {scale} are not a rectangle");
        }
        let scale = f64::from(scale);
        let clamp = |value: f64, limit: u32| value.clamp(0.0, f64::from(limit));
        let left = clamp((f64::from(x) * scale).floor(), capture.0);
        let top = clamp((f64::from(y) * scale).floor(), capture.1);
        let right = clamp(
            ((f64::from(x) + f64::from(width)) * scale).ceil(),
            capture.0,
        )
        .max(left);
        let bottom = clamp(
            ((f64::from(y) + f64::from(height)) * scale).ceil(),
            capture.1,
        )
        .max(top);
        Ok(Self {
            x: left as u32,
            y: top as u32,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        })
    }

    /// Bounding box of `self` and the pixel `(x, y)`.
    fn including(self, x: u32, y: u32) -> Self {
        let left = self.x.min(x);
        let top = self.y.min(y);
        let right = self.right().max(u64::from(x) + 1);
        let bottom = self.bottom().max(u64::from(y) + 1);
        Self {
            x: left,
            y: top,
            width: (right - u64::from(left)) as u32,
            height: (bottom - u64::from(top)) as u32,
        }
    }
}

// ---------------------------------------------------------------------------
// Known-difference ledger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KnownDifferenceLedger {
    pub schema_version: u32,
    /// The fixture spec revision the ledger belongs to.
    pub suite: String,
    pub entries: Vec<KnownDifference>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KnownDifference {
    pub id: String,
    pub kind: DifferenceKind,
    /// The surface or UI area the difference shows on.
    pub surface: String,
    /// Capture regions the difference covers. Always empty for behavior
    /// differences; empty for a pixel difference whose regions have not been
    /// captured yet.
    #[serde(default)]
    pub regions: Vec<LedgerRegion>,
    pub cause: String,
    pub proof: Vec<ProofRef>,
    pub approval: Approval,
    /// The probe element an `element` difference is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    /// The desktop baselines (`linux`, `mac`, `windows`) an `element`
    /// difference applies to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baselines: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
    /// Pixels differ inside `regions`.
    Pixels,
    /// Input or focus behavior differs; it explains no pixels.
    Behavior,
    /// A desktop baseline shows `element` and the web does not. Explains
    /// only that element: the geometry mismatch of it missing on the web,
    /// and changed pixels inside its box on the Linux capture. Nothing
    /// around it, so a shift it causes stays unexplained.
    Element,
}

/// The desktop baselines an element difference may name.
const DESKTOP_BASELINES: [&str; 3] = ["linux", "mac", "windows"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LedgerRegion {
    pub scene: String,
    pub rect: DeviceRect,
}

/// An artifact that proves an entry's cause.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProofRef {
    /// Repository-relative path. It must exist in this repository unless
    /// `dependency` names the pinned dependency that holds it.
    pub path: String,
    /// Section, symbol or line inside `path`.
    pub locator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<PinnedDependency>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PinnedDependency {
    pub name: String,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Approval {
    /// Proposed; explains nothing until the user approves it.
    PendingUserApproval,
    /// The user approved the entry for exactly `regions`.
    Approved {
        approver: String,
        /// `YYYY-MM-DD`.
        date: String,
        regions: Vec<LedgerRegion>,
    },
}

/// A rule the ledger breaks. Any issue fails the suite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LedgerIssue {
    pub entry: Option<String>,
    pub problem: String,
}

impl KnownDifferenceLedger {
    pub fn load(path: &Path) -> Result<Self> {
        load_json(path)
    }

    /// Check the ledger rules. `root` is the repository that proof paths
    /// without a dependency are resolved against.
    pub fn validate(&self, root: &Path) -> Vec<LedgerIssue> {
        let mut issues = Vec::new();
        if self.schema_version != LEDGER_SCHEMA_VERSION {
            issues.push(LedgerIssue {
                entry: None,
                problem: format!(
                    "schema_version {} is not {LEDGER_SCHEMA_VERSION}",
                    self.schema_version
                ),
            });
        }
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            let mut problems = Vec::new();
            if entry.id.trim().is_empty() {
                problems.push("id is empty".to_string());
            } else if !seen.insert(entry.id.as_str()) {
                problems.push(format!("duplicate id {}", entry.id));
            }
            if entry.surface.trim().is_empty() {
                problems.push("surface is empty".to_string());
            }
            if entry.cause.trim().is_empty() {
                problems.push("cause is empty".to_string());
            }
            if entry.proof.is_empty() {
                problems.push("no proof artifact for the cause".to_string());
            }
            for proof in &entry.proof {
                problems.extend(proof_problem(proof, root));
            }
            let approved_regions = match &entry.approval {
                Approval::PendingUserApproval => &[][..],
                Approval::Approved {
                    approver,
                    date,
                    regions,
                } => {
                    if approver.trim().is_empty() {
                        problems.push("approval has no approver".to_string());
                    }
                    if !is_iso_date(date) {
                        problems.push(format!("approval date {date:?} is not YYYY-MM-DD"));
                    }
                    regions.as_slice()
                }
            };
            if entry.kind != DifferenceKind::Element && entry.element.is_some() {
                problems.push("only element entries name an element".to_string());
            }
            match entry.kind {
                DifferenceKind::Element => {
                    if entry
                        .element
                        .as_deref()
                        .is_none_or(|element| element.trim().is_empty())
                    {
                        problems.push("an element difference names no element".to_string());
                    }
                    if entry.baselines.is_empty() {
                        problems
                            .push("an element difference names no desktop baseline".to_string());
                    }
                    for baseline in &entry.baselines {
                        if !DESKTOP_BASELINES.contains(&baseline.as_str()) {
                            problems.push(format!(
                                "baseline {baseline} is not a desktop baseline ({})",
                                DESKTOP_BASELINES.join(", ")
                            ));
                        }
                    }
                    if !entry.regions.is_empty() || !approved_regions.is_empty() {
                        problems.push(
                            "an element difference covers no capture regions; its element's box is its extent"
                                .to_string(),
                        );
                    }
                }
                DifferenceKind::Behavior => {
                    if !entry.regions.is_empty() || !approved_regions.is_empty() {
                        problems
                            .push("a behavior difference covers no capture regions".to_string());
                    }
                }
                DifferenceKind::Pixels => {
                    for region in entry.regions.iter().chain(approved_regions) {
                        if region.scene.trim().is_empty()
                            || region.rect.width == 0
                            || region.rect.height == 0
                        {
                            problems.push(format!("region {region:?} is empty"));
                        }
                    }
                    if matches!(entry.approval, Approval::Approved { .. })
                        && !within_approval(&entry.regions, approved_regions)
                    {
                        problems.push("regions grew beyond its approved regions".to_string());
                    }
                }
            }
            issues.extend(problems.into_iter().map(|problem| LedgerIssue {
                entry: Some(entry.id.clone()),
                problem,
            }));
        }
        issues
    }

    /// The approved pixel entry whose region covers `(x, y)` in `scene`. An
    /// entry whose regions grew past its approval explains nothing.
    pub fn explaining_entry(&self, scene: &str, x: u32, y: u32) -> Option<&str> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == DifferenceKind::Pixels)
            .filter(|entry| match &entry.approval {
                Approval::Approved { regions, .. } => within_approval(&entry.regions, regions),
                Approval::PendingUserApproval => false,
            })
            .find(|entry| covers(&entry.regions, scene, x, y))
            .map(|entry| entry.id.as_str())
    }

    /// Approved element entries as `(entry id, element, baselines)`.
    pub fn approved_elements(&self) -> Vec<(&str, &str, &[String])> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == DifferenceKind::Element)
            .filter(|entry| matches!(entry.approval, Approval::Approved { .. }))
            .filter_map(|entry| {
                Some((
                    entry.id.as_str(),
                    entry.element.as_deref()?,
                    entry.baselines.as_slice(),
                ))
            })
            .collect()
    }

    /// A pending pixel entry whose proposed region covers `(x, y)`.
    pub fn pending_entry(&self, scene: &str, x: u32, y: u32) -> Option<&str> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == DifferenceKind::Pixels)
            .filter(|entry| entry.approval == Approval::PendingUserApproval)
            .find(|entry| covers(&entry.regions, scene, x, y))
            .map(|entry| entry.id.as_str())
    }
}

fn covers(regions: &[LedgerRegion], scene: &str, x: u32, y: u32) -> bool {
    regions
        .iter()
        .any(|region| region.scene == scene && region.rect.contains_point(x, y))
}

/// Every region lies inside one approved region of the same scene.
fn within_approval(regions: &[LedgerRegion], approved: &[LedgerRegion]) -> bool {
    regions.iter().all(|region| {
        approved.iter().any(|allowed| {
            allowed.scene == region.scene && allowed.rect.contains_rect(&region.rect)
        })
    })
}

fn proof_problem(proof: &ProofRef, root: &Path) -> Option<String> {
    if proof.path.trim().is_empty() || proof.locator.trim().is_empty() {
        return Some(format!("proof {proof:?} needs a path and a locator"));
    }
    match &proof.dependency {
        Some(dependency) => (dependency.name.trim().is_empty()
            || dependency.revision.trim().is_empty())
        .then(|| format!("proof {} names no dependency revision", proof.path)),
        None => (!root.join(&proof.path).exists())
            .then(|| format!("proof artifact {} does not exist", proof.path)),
    }
}

fn is_iso_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// One way two snapshots of the same scene disagree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeometryMismatch {
    pub subject: String,
    pub baseline: String,
    pub candidate: String,
}

/// Layout equality of `candidate` against `baseline` for `scene`: exact,
/// except that element and surface edges may lie up to `edge_tolerance`
/// logical px apart (the macOS baseline's tolerance; 0 for every other
/// comparison).
pub fn compare_geometry(
    scene: &SceneSpec,
    baseline: &ProbeSnapshot,
    candidate: &ProbeSnapshot,
    edge_tolerance: f32,
) -> Vec<GeometryMismatch> {
    let mut comparison = Comparison {
        mismatches: Vec::new(),
        edge_tolerance,
    };
    comparison.text(
        "fixture revision",
        &baseline.fixture_revision,
        &candidate.fixture_revision,
    );
    comparison.text("theme", &baseline.theme, &candidate.theme);
    comparison.text("locale", &baseline.locale, &candidate.locale);
    comparison.text(
        "viewport",
        &format!("{:?}", baseline.viewport),
        &format!("{:?}", candidate.viewport),
    );
    comparison.text(
        "scale",
        &baseline.scale.to_string(),
        &candidate.scale.to_string(),
    );
    comparison.text(
        "tick",
        &baseline.tick_us.to_string(),
        &candidate.tick_us.to_string(),
    );
    for (role, snapshot) in [("baseline", baseline), ("candidate", candidate)] {
        comparison.text(
            &format!("{role} settled"),
            &true.to_string(),
            &snapshot.settled.to_string(),
        );
    }

    let baseline_elements = element_bounds(baseline);
    let candidate_elements = element_bounds(candidate);
    for id in baseline_elements
        .keys()
        .chain(candidate_elements.keys())
        .collect::<BTreeSet<_>>()
    {
        comparison.bounds(
            &format!("element {id}"),
            baseline_elements.get(id).copied(),
            candidate_elements.get(id).copied(),
        );
    }
    for region in &scene.regions {
        for elements in [&baseline_elements, &candidate_elements] {
            comparison.text(
                &format!("named region {region}"),
                "present",
                if elements.contains_key(region.as_str()) {
                    "present"
                } else {
                    "missing"
                },
            );
        }
    }

    let mut native_views = true;
    for (role, snapshot) in [("baseline", baseline), ("candidate", candidate)] {
        match shows_native_views(&snapshot.platform) {
            Some(shows) => native_views &= shows,
            None => comparison.text(
                &format!("{role} platform"),
                "one of mac, windows, linux, web",
                &snapshot.platform,
            ),
        }
    }

    let baseline_surfaces = surfaces_by_id(baseline);
    let candidate_surfaces = surfaces_by_id(candidate);
    for id in baseline_surfaces
        .keys()
        .chain(candidate_surfaces.keys())
        .collect::<BTreeSet<_>>()
    {
        let baseline_surface = baseline_surfaces.get(id);
        let candidate_surface = candidate_surfaces.get(id);
        comparison.bounds(
            &format!("surface {id}"),
            baseline_surface.map(|surface| surface.bounds),
            candidate_surface.map(|surface| surface.bounds),
        );
        if native_views {
            if let (Some(baseline_surface), Some(candidate_surface)) =
                (baseline_surface, candidate_surface)
            {
                comparison.regions(
                    &format!("surface {id} visible"),
                    baseline_surface.visible.as_deref(),
                    candidate_surface.visible.as_deref(),
                );
            }
        }
    }
    comparison.mismatches
}

/// The mismatches found so far, and how far edges may lie apart.
struct Comparison {
    mismatches: Vec<GeometryMismatch>,
    edge_tolerance: f32,
}

impl Comparison {
    fn report(&mut self, subject: &str, agree: bool, baseline: String, candidate: String) {
        if !agree {
            self.mismatches.push(GeometryMismatch {
                subject: subject.to_string(),
                baseline,
                candidate,
            });
        }
    }

    fn text(&mut self, subject: &str, baseline: &str, candidate: &str) {
        self.report(
            subject,
            baseline == candidate,
            baseline.to_string(),
            candidate.to_string(),
        );
    }

    fn bounds(&mut self, subject: &str, baseline: Option<[f32; 4]>, candidate: Option<[f32; 4]>) {
        let agree = match (baseline, candidate) {
            (Some(baseline), Some(candidate)) => {
                edges_agree(baseline, candidate, self.edge_tolerance)
            }
            (None, None) => true,
            _ => false,
        };
        self.report(
            subject,
            agree,
            describe_bounds(baseline),
            describe_bounds(candidate),
        );
    }

    fn regions(
        &mut self,
        subject: &str,
        baseline: Option<&[[f32; 4]]>,
        candidate: Option<&[[f32; 4]]>,
    ) {
        let agree = match (baseline, candidate) {
            (Some(baseline), Some(candidate)) => {
                baseline.len() == candidate.len()
                    && baseline.iter().zip(candidate).all(|(baseline, candidate)| {
                        edges_agree(*baseline, *candidate, self.edge_tolerance)
                    })
            }
            (None, None) => true,
            _ => false,
        };
        self.report(
            subject,
            agree,
            format!("{baseline:?}"),
            format!("{candidate:?}"),
        );
    }
}

/// Whether every edge (left, top, right, bottom) of two `[x, y, width,
/// height]` boxes lies within `tolerance` logical px of the other's. With
/// no tolerance the boxes must be equal. A tolerance is compared at the
/// coordinates' own resolution: an edge computed in `f32` carries up to one
/// unit of rounding at its magnitude, so a stated 0.05 is not lost to it.
fn edges_agree(baseline: [f32; 4], candidate: [f32; 4], tolerance: f32) -> bool {
    if tolerance == 0.0 {
        return baseline == candidate;
    }
    let edges = |[x, y, width, height]: [f32; 4]| [x, y, x + width, y + height];
    edges(baseline)
        .into_iter()
        .zip(edges(candidate))
        .all(|(baseline, candidate)| {
            let rounding = f32::EPSILON * baseline.abs().max(candidate.abs()).max(1.0);
            (baseline - candidate).abs() <= tolerance + rounding
        })
}

/// Whether a platform shows child surfaces as native views, so its probe
/// reports their visible regions. Linux draws a fallback panel in their
/// layout bounds instead (`browser-view` builds native surfaces for macOS
/// and Windows only); the web shows them as DOM elements. `None` for a
/// platform the probe contract does not name.
fn shows_native_views(platform: &str) -> Option<bool> {
    match platform {
        "mac" | "windows" | "web" => Some(true),
        "linux" => Some(false),
        _ => None,
    }
}

fn element_bounds(snapshot: &ProbeSnapshot) -> BTreeMap<&str, [f32; 4]> {
    snapshot
        .elements
        .iter()
        .map(|element| (element.id.as_str(), element.bounds))
        .collect()
}

fn surfaces_by_id(snapshot: &ProbeSnapshot) -> BTreeMap<&str, &ProbeSurface> {
    snapshot
        .surfaces
        .iter()
        .map(|surface| (surface.id.as_str(), surface))
        .collect()
}

/// Bit-exact rendering of bounds: `Debug` prints the shortest string that
/// round-trips, so equal strings mean equal values (`-0.0` is kept apart
/// from `0.0`, which is a layout difference worth reporting).
fn describe_bounds(bounds: Option<[f32; 4]>) -> String {
    bounds.map_or_else(|| "missing".to_string(), |bounds| format!("{bounds:?}"))
}

// ---------------------------------------------------------------------------
// Pixels
// ---------------------------------------------------------------------------

/// The capture rectangles excluded for the scene's declared surfaces, read
/// from the web snapshot of the same frame.
pub fn declared_surface_exclusions(
    scene: &SceneSpec,
    snapshot: &ProbeSnapshot,
    capture: (u32, u32),
) -> Result<Vec<DeviceRect>> {
    let declared: BTreeSet<&str> = scene.surfaces.iter().map(String::as_str).collect();
    let mut problems = Vec::new();
    for surface in &snapshot.surfaces {
        if !declared.contains(surface.id.as_str()) {
            problems.push(format!(
                "undeclared surface {} in the snapshot of scene {}",
                surface.id, scene.id
            ));
        }
    }
    for id in &declared {
        if !snapshot.surfaces.iter().any(|surface| surface.id == *id) {
            problems.push(format!(
                "declared surface {id} is missing from the snapshot of scene {}",
                scene.id
            ));
        }
    }
    if !problems.is_empty() {
        bail!("{}", problems.join("; "));
    }
    let mut rects = Vec::new();
    for surface in &snapshot.surfaces {
        let Some(visible_regions) = &surface.visible else {
            bail!(
                "surface {} reports no visible region in the snapshot of scene {}",
                surface.id,
                scene.id
            );
        };
        for visible in visible_regions {
            let rect = DeviceRect::covering(*visible, snapshot.scale, capture)
                .with_context(|| format!("surface {} visible region", surface.id))?;
            if rect.width > 0 && rect.height > 0 {
                rects.push(rect);
            }
        }
    }
    Ok(rects)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PixelClassification {
    pub changed: u64,
    pub inside_declared_surfaces: u64,
    /// Changed pixels per approved entry id.
    pub explained: BTreeMap<String, u64>,
    pub unexplained: u64,
    /// Bounding box of the unexplained pixels.
    pub unexplained_bounds: Option<DeviceRect>,
    /// Unexplained pixels that a pending entry proposes to cover.
    pub inside_pending_entries: BTreeMap<String, u64>,
}

/// Attribute every changed pixel of `diff` to a declared surface, an
/// approved ledger entry, or nothing.
pub fn classify_changed_pixels(
    scene: &str,
    diff: &PixelDiff,
    surfaces: &[DeviceRect],
    elements: &[(String, DeviceRect)],
    ledger: &KnownDifferenceLedger,
) -> PixelClassification {
    let mut classification = PixelClassification {
        changed: 0,
        inside_declared_surfaces: 0,
        explained: BTreeMap::new(),
        unexplained: 0,
        unexplained_bounds: None,
        inside_pending_entries: BTreeMap::new(),
    };
    for (x, y) in diff.changed_positions() {
        classification.changed += 1;
        if surfaces.iter().any(|rect| rect.contains_point(x, y)) {
            classification.inside_declared_surfaces += 1;
        } else if let Some((entry, _)) = elements.iter().find(|(_, rect)| rect.contains_point(x, y))
        {
            *classification.explained.entry(entry.clone()).or_default() += 1;
        } else if let Some(entry) = ledger.explaining_entry(scene, x, y) {
            *classification
                .explained
                .entry(entry.to_string())
                .or_default() += 1;
        } else {
            classification.unexplained += 1;
            classification.unexplained_bounds = Some(match classification.unexplained_bounds {
                Some(bounds) => bounds.including(x, y),
                None => DeviceRect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                },
            });
            if let Some(entry) = ledger.pending_entry(scene, x, y) {
                *classification
                    .inside_pending_entries
                    .entry(entry.to_string())
                    .or_default() += 1;
            }
        }
    }
    classification
}

/// Changed pixels between two web runs inside the surface rectangles.
pub fn surface_repeat_difference(
    first: &image::RgbaImage,
    second: &image::RgbaImage,
    surfaces: &[DeviceRect],
) -> Result<u64> {
    let diff = diff_pixels(
        first,
        second,
        VisualDiffThresholds::default().pixel_channel_delta,
    )?;
    Ok(diff
        .changed_positions()
        .filter(|(x, y)| surfaces.iter().any(|rect| rect.contains_point(*x, *y)))
        .count() as u64)
}

// ---------------------------------------------------------------------------
// Settled polling
// ---------------------------------------------------------------------------

/// A monotonic clock the poller can read and wait on.
pub trait PollClock {
    fn now(&self) -> Duration;
    fn sleep(&mut self, duration: Duration);
}

/// The process's monotonic clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemPollClock {
    origin: Instant,
}

impl Default for SystemPollClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl PollClock for SystemPollClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettlePolicy {
    pub timeout: Duration,
    pub interval: Duration,
}

/// The probe never reported `settled` within the policy's timeout.
#[derive(Debug, Clone, PartialEq)]
pub struct SettleTimeout {
    pub attempts: u32,
    pub waited: Duration,
    pub last: ProbeSnapshot,
}

impl std::fmt::Display for SettleTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "probe not settled after {} attempts over {} ms (last tick {} us)",
            self.attempts,
            self.waited.as_millis(),
            self.last.tick_us
        )
    }
}

impl std::error::Error for SettleTimeout {}

/// Read the probe until it reports `settled`. The first read happens at
/// once; a further read happens only when it would still fall within the
/// timeout, so the attempt count depends on the policy alone. Probe errors
/// end polling.
pub fn poll_until_settled(
    clock: &mut impl PollClock,
    policy: SettlePolicy,
    probe: impl FnMut() -> Result<ProbeSnapshot>,
) -> Result<ProbeSnapshot> {
    poll_until(clock, policy, probe, |snapshot| snapshot.settled)
}

/// [`poll_until_settled`] for the first snapshot `accept` takes; the
/// timeout's `last` is the last snapshot read.
pub fn poll_until(
    clock: &mut impl PollClock,
    policy: SettlePolicy,
    mut probe: impl FnMut() -> Result<ProbeSnapshot>,
    accept: impl Fn(&ProbeSnapshot) -> bool,
) -> Result<ProbeSnapshot> {
    if policy.interval.is_zero() {
        bail!("settle polling interval must be positive");
    }
    let start = clock.now();
    let mut attempts = 0_u32;
    loop {
        attempts += 1;
        let snapshot = probe().context("read the parity probe")?;
        if accept(&snapshot) {
            return Ok(snapshot);
        }
        let waited = clock.now().saturating_sub(start);
        if waited + policy.interval > policy.timeout {
            return Err(SettleTimeout {
                attempts,
                waited,
                last: snapshot,
            }
            .into());
        }
        clock.sleep(policy.interval);
    }
}

// ---------------------------------------------------------------------------
// Suite
// ---------------------------------------------------------------------------

/// Capture directories hold `<scene>.png` and `<scene>.json` (probe
/// snapshot); `mac_geometry` holds only snapshots.
#[derive(Debug, Clone)]
pub struct WebSuiteInputs {
    pub spec: PathBuf,
    pub web: PathBuf,
    pub web_repeat: PathBuf,
    pub desktop: PathBuf,
    /// macOS snapshots; `None` when the run has none, and then no scene
    /// that compares geometry can pass.
    pub mac_geometry: Option<PathBuf>,
    pub ledger: PathBuf,
    pub root: PathBuf,
    /// Heatmaps are written here as `<scene>.png`.
    pub heatmaps: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebSuiteReport {
    pub schema_version: u32,
    pub ledger: String,
    pub ledger_issues: Vec<LedgerIssue>,
    pub scenes: Vec<SceneReport>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SceneReport {
    pub scene: String,
    pub gate: Gate,
    /// The web snapshot against the scene the spec describes.
    pub scene_state: Vec<GeometryMismatch>,
    pub geometry_vs_linux: Vec<GeometryMismatch>,
    /// `None` when the run had no macOS snapshots.
    pub geometry_vs_mac: Option<Vec<GeometryMismatch>>,
    pub geometry_web_repeat: Vec<GeometryMismatch>,
    /// Geometry mismatches an approved element entry explains; they do not
    /// fail the scene.
    pub geometry_explained: Vec<ExplainedMismatch>,
    /// Declared surface rectangles excluded from the pixel comparison.
    pub declared_surfaces: Vec<DeviceRect>,
    pub pixels: Option<ScenePixels>,
    /// Changed pixels between the two web runs over the whole frame, for
    /// scenes gated on web run-to-run identity.
    pub web_repeat_changed: Option<u64>,
    /// Why the scene could not be compared (a missing or unreadable
    /// capture); such a scene fails.
    pub error: Option<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScenePixels {
    /// The threshold-0 comparison against Linux.
    pub visual_diff: VisualDiffReport,
    pub classification: PixelClassification,
    pub heatmap: String,
    /// Changed pixels between the two web runs inside declared surfaces.
    pub surface_repeat_changed: u64,
}

pub fn run_web_suite(inputs: &WebSuiteInputs) -> Result<WebSuiteReport> {
    let spec = CaptureSpecFile::load(&inputs.spec)?;
    let ledger = KnownDifferenceLedger::load(&inputs.ledger)?;
    let ledger_issues = ledger.validate(&inputs.root);
    let scenes = spec
        .scenes()
        .iter()
        .map(|scene| {
            run_scene(scene, &ledger, inputs).unwrap_or_else(|error| SceneReport {
                scene: scene.id.clone(),
                gate: scene.gate,
                scene_state: Vec::new(),
                geometry_vs_linux: Vec::new(),
                geometry_vs_mac: None,
                geometry_web_repeat: Vec::new(),
                geometry_explained: Vec::new(),
                declared_surfaces: Vec::new(),
                pixels: None,
                web_repeat_changed: None,
                error: Some(format!("{error:#}")),
                passed: false,
            })
        })
        .collect::<Vec<_>>();
    let passed = ledger_issues.is_empty() && scenes.iter().all(|scene| scene.passed);
    Ok(WebSuiteReport {
        schema_version: REPORT_SCHEMA_VERSION,
        ledger: inputs.ledger.display().to_string(),
        ledger_issues,
        scenes,
        passed,
    })
}

fn run_scene(
    scene: &SceneSpec,
    ledger: &KnownDifferenceLedger,
    inputs: &WebSuiteInputs,
) -> Result<SceneReport> {
    let snapshot_path = |dir: &Path| dir.join(format!("{}.json", scene.id));
    let capture_path = |dir: &Path| dir.join(format!("{}.png", scene.id));
    let web: ProbeSnapshot = load_json(&snapshot_path(&inputs.web))?;
    let scene_state = compare_scene_state(scene, &web);
    let capture = scene.capture_size()?;
    let declared_surfaces = declared_surface_exclusions(scene, &web, capture)?;
    if scene.gate == Gate::Smoke {
        let passed = scene_state.is_empty();
        return Ok(SceneReport {
            scene: scene.id.clone(),
            gate: scene.gate,
            scene_state,
            geometry_vs_linux: Vec::new(),
            geometry_vs_mac: None,
            geometry_web_repeat: Vec::new(),
            geometry_explained: Vec::new(),
            declared_surfaces,
            pixels: None,
            web_repeat_changed: None,
            error: None,
            passed,
        });
    }

    let web_repeat: ProbeSnapshot = load_json(&snapshot_path(&inputs.web_repeat))?;
    let linux: ProbeSnapshot = load_json(&snapshot_path(&inputs.desktop))?;
    let elements = ledger.approved_elements();
    let mut geometry_explained = Vec::new();
    let geometry_vs_linux = explain_elements(
        compare_geometry(scene, &linux, &web, 0.0),
        "linux",
        &elements,
        &mut geometry_explained,
    );
    let geometry_vs_mac = match &inputs.mac_geometry {
        Some(dir) => {
            let mac: ProbeSnapshot = load_json(&snapshot_path(dir))?;
            Some(explain_elements(
                compare_geometry(scene, &mac, &web, scene.mac_geometry_tolerance),
                "mac",
                &elements,
                &mut geometry_explained,
            ))
        }
        None => None,
    };
    let geometry_web_repeat = compare_geometry(scene, &web, &web_repeat, 0.0);

    let pixels = if scene.gate == Gate::Pixels {
        let web_path = capture_path(&inputs.web);
        let linux_path = capture_path(&inputs.desktop);
        let web_image = load_sized_capture(&web_path, capture)?;
        let linux_image = load_sized_capture(&linux_path, capture)?;
        let repeat_image = load_sized_capture(&capture_path(&inputs.web_repeat), capture)?;
        let thresholds = VisualDiffThresholds {
            pixel_channel_delta: scene.linux_channel_tolerance,
            ..VisualDiffThresholds::default()
        };
        let diff = diff_pixels(&linux_image, &web_image, thresholds.pixel_channel_delta)?;
        let heatmap = inputs.heatmaps.join(format!("{}.png", scene.id));
        save_capture_image(&heatmap, &diff.heatmap(&web_image))?;
        // Approved desktop-only elements, by their box on the Linux capture.
        let mut element_rects = Vec::new();
        for (entry, element, baselines) in &elements {
            if !baselines.iter().any(|baseline| baseline == "linux") {
                continue;
            }
            if let Some(found) = linux.elements.iter().find(|found| found.id == *element) {
                element_rects.push((
                    entry.to_string(),
                    DeviceRect::covering(found.bounds, linux.scale, capture)?,
                ));
            }
        }
        Some(ScenePixels {
            visual_diff: diff.report(&linux_path, &web_path, thresholds),
            classification: classify_changed_pixels(
                &scene.id,
                &diff,
                &declared_surfaces,
                &element_rects,
                ledger,
            ),
            heatmap: heatmap.display().to_string(),
            surface_repeat_changed: surface_repeat_difference(
                &web_image,
                &repeat_image,
                &declared_surfaces,
            )?,
        })
    } else {
        None
    };
    let web_repeat_changed = if scene.gate == Gate::GeometryAndWebRepeat {
        let web_image = load_sized_capture(&capture_path(&inputs.web), capture)?;
        let repeat_image = load_sized_capture(&capture_path(&inputs.web_repeat), capture)?;
        let thresholds = VisualDiffThresholds::default();
        Some(
            diff_pixels(&web_image, &repeat_image, thresholds.pixel_channel_delta)?
                .changed_pixels(),
        )
    } else {
        None
    };

    let passed = scene_state.is_empty()
        && web_repeat_changed.is_none_or(|changed| changed == 0)
        && geometry_vs_linux.is_empty()
        && geometry_vs_mac.as_ref().is_some_and(Vec::is_empty)
        && geometry_web_repeat.is_empty()
        && pixels.as_ref().is_none_or(|pixels| {
            pixels.classification.unexplained == 0 && pixels.surface_repeat_changed == 0
        });
    Ok(SceneReport {
        scene: scene.id.clone(),
        gate: scene.gate,
        scene_state,
        geometry_vs_linux,
        geometry_vs_mac,
        geometry_web_repeat,
        geometry_explained,
        declared_surfaces,
        pixels,
        web_repeat_changed,
        error: None,
        passed,
    })
}

/// A geometry mismatch against a desktop baseline that an approved ledger
/// entry explains.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExplainedMismatch {
    pub entry: String,
    /// `linux` or `mac`.
    pub baseline: String,
    pub mismatch: GeometryMismatch,
}

/// The mismatches no approved element entry explains. An entry explains
/// exactly one form: its element present on the desktop baseline and
/// missing on the web.
fn explain_elements(
    mismatches: Vec<GeometryMismatch>,
    baseline: &str,
    elements: &[(&str, &str, &[String])],
    explained: &mut Vec<ExplainedMismatch>,
) -> Vec<GeometryMismatch> {
    let mut unexplained = Vec::new();
    for mismatch in mismatches {
        let entry = elements.iter().find(|(_, element, baselines)| {
            baselines.iter().any(|named| named == baseline)
                && mismatch.subject == format!("element {element}")
                && mismatch.candidate == "missing"
                && mismatch.baseline != "missing"
        });
        match entry {
            Some((entry, _, _)) => explained.push(ExplainedMismatch {
                entry: entry.to_string(),
                baseline: baseline.to_string(),
                mismatch,
            }),
            None => unexplained.push(mismatch),
        }
    }
    unexplained
}

/// The web snapshot is of the scene the spec asked for: its theme, locale,
/// viewport and scale, and settled.
pub fn compare_scene_state(scene: &SceneSpec, snapshot: &ProbeSnapshot) -> Vec<GeometryMismatch> {
    let expected = [
        (
            "theme",
            scene.theme.as_str().to_string(),
            snapshot.theme.clone(),
        ),
        (
            "locale",
            scene.locale.as_str().to_string(),
            snapshot.locale.clone(),
        ),
        (
            "viewport",
            format!("{:?}", (scene.viewport.0 as f32, scene.viewport.1 as f32)),
            format!("{:?}", snapshot.viewport),
        ),
        ("scale", scene.scale.to_string(), snapshot.scale.to_string()),
        ("settled", true.to_string(), snapshot.settled.to_string()),
    ];
    expected
        .into_iter()
        .filter(|(_, wanted, found)| wanted != found)
        .map(|(subject, wanted, found)| GeometryMismatch {
            subject: format!("scene {subject}"),
            baseline: wanted,
            candidate: found,
        })
        .collect()
}

fn load_sized_capture(path: &Path, size: (u32, u32)) -> Result<image::RgbaImage> {
    let image = load_capture(path, "scene")?;
    if image.dimensions() != size {
        bail!(
            "capture {} is {}x{}, expected {}x{}",
            path.display(),
            image.width(),
            image.height(),
            size.0,
            size.1
        );
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_spec::{
        GeometryTolerance, Locale, PixelTolerance, Renderer, SceneTemplate, Theme,
        CAPTURE_SPEC_FILE,
    };

    const SCENE: &str = "settings.light.en";

    fn rect(x: u32, y: u32, width: u32, height: u32) -> DeviceRect {
        DeviceRect {
            x,
            y,
            width,
            height,
        }
    }

    fn template(surfaces: &[&str]) -> SceneTemplate {
        SceneTemplate {
            id: "settings".to_string(),
            client: crate::capture_spec::ClientState::Returning,
            route: "/view/settings".to_string(),
            regions: vec!["sidebar".to_string(), "content".to_string()],
            surfaces: surfaces.iter().map(|id| id.to_string()).collect(),
            gate: Gate::Pixels,
            renderer: Renderer::Webgl,
            steps: Vec::new(),
        }
    }

    fn capture_spec(template: SceneTemplate) -> CaptureSpecFile {
        CaptureSpecFile {
            viewport: (8, 4),
            scale: 2.0,
            themes: vec![Theme::Light],
            locales: vec![Locale::En],
            pixel_tolerance: PixelTolerance::default(),
            geometry_tolerance: GeometryTolerance::default(),
            scenes: vec![template],
        }
    }

    /// `SCENE`: the settings template in light and English.
    fn scene(surfaces: &[&str]) -> SceneSpec {
        let scenes = capture_spec(template(surfaces)).scenes();
        assert_eq!(scenes[0].id, SCENE);
        scenes.into_iter().next().unwrap()
    }

    fn snapshot(platform: &str) -> ProbeSnapshot {
        ProbeSnapshot {
            fixture_revision: "fixture-1".to_string(),
            binary: format!("{platform}-build"),
            platform: platform.to_string(),
            theme: "light".to_string(),
            locale: "en".to_string(),
            viewport: (8.0, 4.0),
            scale: 2.0,
            tick_us: 1_000,
            settled: true,
            elements: vec![
                ProbeElement {
                    id: "sidebar".to_string(),
                    bounds: [0.0, 0.0, 2.0, 4.0],
                },
                ProbeElement {
                    id: "content".to_string(),
                    bounds: [2.0, 0.0, 6.0, 4.0],
                },
            ],
            surfaces: Vec::new(),
            sample: 1,
            extra: serde_json::Map::new(),
        }
    }

    /// A surface on a platform that shows it as a native view.
    fn surface(id: &str, bounds: [f32; 4], visible: Vec<[f32; 4]>) -> ProbeSurface {
        ProbeSurface {
            id: id.to_string(),
            bounds,
            visible: Some(visible),
        }
    }

    /// A surface on a platform that draws a fallback panel instead.
    fn panel(id: &str, bounds: [f32; 4]) -> ProbeSurface {
        ProbeSurface {
            id: id.to_string(),
            bounds,
            visible: None,
        }
    }

    fn proof() -> Vec<ProofRef> {
        vec![ProofRef {
            path: "docs/proof.md".to_string(),
            locator: "Cause".to_string(),
            dependency: None,
        }]
    }

    fn pixel_entry(id: &str, regions: Vec<LedgerRegion>, approval: Approval) -> KnownDifference {
        KnownDifference {
            id: id.to_string(),
            kind: DifferenceKind::Pixels,
            surface: "editor".to_string(),
            regions,
            cause: "Rounded popup cuts the surface by its bounding box".to_string(),
            proof: proof(),
            approval,
            element: None,
            baselines: Vec::new(),
        }
    }

    fn element_entry(id: &str, element: &str, approval: Approval) -> KnownDifference {
        KnownDifference {
            id: id.to_string(),
            kind: DifferenceKind::Element,
            surface: "top bar".to_string(),
            regions: Vec::new(),
            cause: "A desktop-only control".to_string(),
            proof: proof(),
            approval,
            element: Some(element.to_string()),
            baselines: vec!["linux".to_string(), "mac".to_string()],
        }
    }

    fn region(scene: &str, rect: DeviceRect) -> LedgerRegion {
        LedgerRegion {
            scene: scene.to_string(),
            rect,
        }
    }

    fn approved(regions: Vec<LedgerRegion>) -> Approval {
        Approval::Approved {
            approver: "user".to_string(),
            date: "2026-12-04".to_string(),
            regions,
        }
    }

    fn ledger(entries: Vec<KnownDifference>) -> KnownDifferenceLedger {
        KnownDifferenceLedger {
            schema_version: LEDGER_SCHEMA_VERSION,
            suite: "20261204-web-parity".to_string(),
            entries,
        }
    }

    /// A repository root holding the proof file the test entries cite.
    fn proof_root() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/proof.md"), "# Cause\n").unwrap();
        root
    }

    fn solid(width: u32, height: u32) -> image::RgbaImage {
        image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]))
    }

    fn with_changed(mut image: image::RgbaImage, pixels: &[(u32, u32)]) -> image::RgbaImage {
        for &(x, y) in pixels {
            image.put_pixel(x, y, image::Rgba([200, 20, 30, 255]));
        }
        image
    }

    fn problems(issues: &[LedgerIssue]) -> Vec<String> {
        issues.iter().map(|issue| issue.problem.clone()).collect()
    }

    // --- device rectangles -------------------------------------------------

    #[test]
    fn covering_rounds_logical_bounds_outward_at_scale() {
        assert_eq!(
            DeviceRect::covering([1.25, 0.5, 2.5, 1.0], 2.0, (16, 8)).unwrap(),
            rect(2, 1, 6, 2)
        );
        assert_eq!(
            DeviceRect::covering([1.3, 0.0, 1.0, 1.0], 2.0, (16, 8)).unwrap(),
            rect(2, 0, 3, 2)
        );
    }

    #[test]
    fn covering_clips_to_the_capture_and_rejects_non_finite_bounds() {
        assert_eq!(
            DeviceRect::covering([6.0, 2.0, 4.0, 4.0], 2.0, (16, 8)).unwrap(),
            rect(12, 4, 4, 4)
        );
        assert!(DeviceRect::covering([f32::NAN, 0.0, 1.0, 1.0], 2.0, (16, 8)).is_err());
        assert!(DeviceRect::covering([0.0, 0.0, -1.0, 1.0], 2.0, (16, 8)).is_err());
    }

    // --- geometry ----------------------------------------------------------

    #[test]
    fn identical_layouts_have_no_geometry_mismatch() {
        assert!(
            compare_geometry(&scene(&[]), &snapshot("linux"), &snapshot("web"), 0.0).is_empty()
        );
    }

    #[test]
    fn a_sub_pixel_bounds_change_is_a_geometry_mismatch() {
        let mut web = snapshot("web");
        web.elements[1].bounds[2] = 6.001;
        let mismatches = compare_geometry(&scene(&[]), &snapshot("linux"), &web, 0.0);
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].subject, "element content");
    }

    #[test]
    fn missing_named_regions_and_extra_elements_are_mismatches() {
        let mut web = snapshot("web");
        web.elements.remove(0);
        web.elements.push(ProbeElement {
            id: "toast".to_string(),
            bounds: [0.0, 0.0, 1.0, 1.0],
        });
        let subjects: Vec<String> = compare_geometry(&scene(&[]), &snapshot("linux"), &web, 0.0)
            .into_iter()
            .map(|mismatch| mismatch.subject)
            .collect();
        assert!(subjects.contains(&"element sidebar".to_string()));
        assert!(subjects.contains(&"element toast".to_string()));
        assert!(subjects.contains(&"named region sidebar".to_string()));
    }

    #[test]
    fn visible_regions_are_compared_only_between_native_view_platforms() {
        let editor = |visible: Vec<[f32; 4]>| surface("editor", [2.0, 0.0, 6.0, 4.0], visible);
        let mut web = snapshot("web");
        web.surfaces = vec![editor(vec![[2.0, 0.0, 3.0, 4.0]])];

        // Linux shows a fallback panel instead of a native view: its probe
        // reports the surface's layout bounds and no visible region.
        let mut linux = snapshot("linux");
        linux.surfaces = vec![panel("editor", [2.0, 0.0, 6.0, 4.0])];
        assert!(compare_geometry(&scene(&["editor"]), &linux, &web, 0.0).is_empty());

        // A native-view platform that reports no visible region disagrees.
        let mut silent_mac = snapshot("mac");
        silent_mac.surfaces = vec![panel("editor", [2.0, 0.0, 6.0, 4.0])];
        let subjects: Vec<String> = compare_geometry(&scene(&["editor"]), &silent_mac, &web, 0.0)
            .into_iter()
            .map(|mismatch| mismatch.subject)
            .collect();
        assert_eq!(subjects, vec!["surface editor visible".to_string()]);

        let mut mac = snapshot("mac");
        mac.surfaces = vec![editor(vec![[2.0, 0.0, 6.0, 4.0]])];
        let mismatches = compare_geometry(&scene(&["editor"]), &mac, &web, 0.0);
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].subject, "surface editor visible");

        mac.surfaces = vec![editor(vec![[2.0, 0.0, 3.0, 4.0]])];
        assert!(compare_geometry(&scene(&["editor"]), &mac, &web, 0.0).is_empty());
    }

    #[test]
    fn a_web_surface_without_a_visible_region_cannot_be_excluded() {
        let mut web = snapshot("web");
        web.surfaces = vec![panel("editor", [2.0, 0.0, 6.0, 4.0])];
        let error = declared_surface_exclusions(&scene(&["editor"]), &web, (16, 8)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("surface editor reports no visible region"),
            "{error}"
        );
    }

    #[test]
    fn snapshot_fields_the_suite_does_not_read_are_kept() {
        let mut json = serde_json::to_value(snapshot("web")).unwrap();
        json["focused"] = serde_json::json!("composer");
        json["text"] = serde_json::json!({ "composer": "日本語" });
        let parsed: ProbeSnapshot = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(parsed.extra["focused"], "composer");
        assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
    }

    #[test]
    fn an_unknown_platform_is_a_mismatch() {
        let mut other = snapshot("haiku");
        other.surfaces = Vec::new();
        let subjects: Vec<String> = compare_geometry(&scene(&[]), &other, &snapshot("web"), 0.0)
            .into_iter()
            .map(|mismatch| mismatch.subject)
            .collect();
        assert_eq!(subjects, vec!["baseline platform".to_string()]);
    }

    #[test]
    fn surface_bounds_scene_state_and_settling_are_compared() {
        let mut linux = snapshot("linux");
        linux.surfaces = vec![surface("editor", [2.0, 0.0, 6.0, 4.0], Vec::new())];
        let mut web = snapshot("web");
        web.surfaces = vec![surface(
            "editor",
            [2.0, 0.0, 6.0, 3.5],
            vec![[2.0, 0.0, 6.0, 3.5]],
        )];
        web.locale = "ja".to_string();
        web.settled = false;
        let subjects: Vec<String> = compare_geometry(&scene(&["editor"]), &linux, &web, 0.0)
            .into_iter()
            .map(|mismatch| mismatch.subject)
            .collect();
        assert_eq!(
            subjects,
            vec![
                "locale".to_string(),
                "candidate settled".to_string(),
                "surface editor".to_string(),
            ]
        );
    }

    // --- declared surfaces -------------------------------------------------

    #[test]
    fn declared_surfaces_exclude_their_visible_region_only() {
        let mut web = snapshot("web");
        // Bounds span the content; a popup covers the right half, so only
        // the left half is visible and excluded.
        web.surfaces = vec![surface(
            "editor",
            [2.0, 0.0, 6.0, 4.0],
            vec![[2.0, 0.0, 3.0, 4.0]],
        )];
        assert_eq!(
            declared_surface_exclusions(&scene(&["editor"]), &web, (16, 8)).unwrap(),
            vec![rect(4, 0, 6, 8)]
        );
    }

    #[test]
    fn undeclared_or_missing_surfaces_are_errors() {
        let mut web = snapshot("web");
        web.surfaces = vec![surface(
            "preview",
            [2.0, 0.0, 6.0, 4.0],
            vec![[2.0, 0.0, 6.0, 4.0]],
        )];
        let undeclared = declared_surface_exclusions(&scene(&[]), &web, (16, 8)).unwrap_err();
        assert!(undeclared
            .to_string()
            .contains("undeclared surface preview"));

        let missing =
            declared_surface_exclusions(&scene(&["editor", "preview"]), &web, (16, 8)).unwrap_err();
        assert!(missing.to_string().contains("declared surface editor"));
    }

    #[test]
    fn changed_pixels_inside_declared_surfaces_are_excluded() {
        let baseline = solid(16, 8);
        let candidate = with_changed(solid(16, 8), &[(4, 0), (9, 7)]);
        let diff = diff_pixels(&baseline, &candidate, 0).unwrap();
        let classification =
            classify_changed_pixels(SCENE, &diff, &[rect(4, 0, 6, 8)], &[], &ledger(Vec::new()));
        assert_eq!(classification.changed, 2);
        assert_eq!(classification.inside_declared_surfaces, 2);
        assert_eq!(classification.unexplained, 0);
        assert_eq!(classification.unexplained_bounds, None);
    }

    // --- ledger matching ---------------------------------------------------

    #[test]
    fn a_pixel_outside_every_ledger_entry_is_unexplained() {
        let baseline = solid(16, 8);
        let candidate = with_changed(solid(16, 8), &[(1, 1), (12, 6), (13, 7)]);
        let diff = diff_pixels(&baseline, &candidate, 0).unwrap();
        let regions = vec![region(SCENE, rect(0, 0, 4, 4))];
        let ledger = ledger(vec![pixel_entry(
            "rounded-popup",
            regions.clone(),
            approved(regions),
        )]);
        let classification = classify_changed_pixels(SCENE, &diff, &[], &[], &ledger);
        assert_eq!(classification.explained.get("rounded-popup"), Some(&1));
        assert_eq!(classification.unexplained, 2);
        assert_eq!(classification.unexplained_bounds, Some(rect(12, 6, 2, 2)));
    }

    #[test]
    fn ledger_regions_apply_to_their_own_scene_only() {
        let baseline = solid(16, 8);
        let candidate = with_changed(solid(16, 8), &[(1, 1)]);
        let diff = diff_pixels(&baseline, &candidate, 0).unwrap();
        let regions = vec![region("settings.dark.en", rect(0, 0, 4, 4))];
        let ledger = ledger(vec![pixel_entry(
            "rounded-popup",
            regions.clone(),
            approved(regions),
        )]);
        let classification = classify_changed_pixels(SCENE, &diff, &[], &[], &ledger);
        assert_eq!(classification.unexplained, 1);
    }

    #[test]
    fn a_pending_entry_explains_nothing() {
        let baseline = solid(16, 8);
        let candidate = with_changed(solid(16, 8), &[(1, 1)]);
        let diff = diff_pixels(&baseline, &candidate, 0).unwrap();
        let ledger = ledger(vec![pixel_entry(
            "rounded-popup",
            vec![region(SCENE, rect(0, 0, 4, 4))],
            Approval::PendingUserApproval,
        )]);
        let classification = classify_changed_pixels(SCENE, &diff, &[], &[], &ledger);
        assert_eq!(classification.unexplained, 1);
        assert!(classification.explained.is_empty());
        assert_eq!(
            classification.inside_pending_entries.get("rounded-popup"),
            Some(&1)
        );
    }

    #[test]
    fn an_entry_may_not_grow_past_its_approved_regions() {
        let root = proof_root();
        let grown = ledger(vec![pixel_entry(
            "rounded-popup",
            vec![region(SCENE, rect(0, 0, 5, 4))],
            approved(vec![region(SCENE, rect(0, 0, 4, 4))]),
        )]);
        let issues = grown.validate(root.path());
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].entry.as_deref(), Some("rounded-popup"));
        assert!(issues[0].problem.contains("beyond its approved regions"));

        // A grown entry explains none of its pixels, not even the approved part.
        let diff = diff_pixels(&solid(16, 8), &with_changed(solid(16, 8), &[(1, 1)]), 0).unwrap();
        assert_eq!(
            classify_changed_pixels(SCENE, &diff, &[], &[], &grown).unexplained,
            1
        );

        let moved_scene = ledger(vec![pixel_entry(
            "rounded-popup",
            vec![region("settings.dark.en", rect(0, 0, 4, 4))],
            approved(vec![region(SCENE, rect(0, 0, 4, 4))]),
        )]);
        assert_eq!(moved_scene.validate(root.path()).len(), 1);
    }

    #[test]
    fn an_entry_may_shrink_inside_its_approved_regions() {
        let root = proof_root();
        let shrunk = ledger(vec![pixel_entry(
            "rounded-popup",
            vec![region(SCENE, rect(1, 1, 2, 2))],
            approved(vec![region(SCENE, rect(0, 0, 4, 4))]),
        )]);
        assert_eq!(shrunk.validate(root.path()), Vec::new());
    }

    #[test]
    fn entries_must_prove_their_cause() {
        let root = proof_root();
        let mut no_cause = pixel_entry("a", Vec::new(), Approval::PendingUserApproval);
        no_cause.cause = "  ".to_string();
        let mut no_proof = pixel_entry("b", Vec::new(), Approval::PendingUserApproval);
        no_proof.proof.clear();
        let mut missing_artifact = pixel_entry("c", Vec::new(), Approval::PendingUserApproval);
        missing_artifact.proof[0].path = "docs/absent.md".to_string();
        let mut dependency_artifact = pixel_entry("d", Vec::new(), Approval::PendingUserApproval);
        dependency_artifact.proof[0] = ProofRef {
            path: "vendor/gpui/crates/gpui/src/scene.rs".to_string(),
            locator: "Scene::native_view_visible_region".to_string(),
            dependency: Some(PinnedDependency {
                name: "gpui".to_string(),
                revision: "b15f083e".to_string(),
            }),
        };
        let issues = ledger(vec![
            no_cause,
            no_proof,
            missing_artifact,
            dependency_artifact,
        ])
        .validate(root.path());
        let by_entry: Vec<(Option<String>, bool)> = issues
            .iter()
            .map(|issue| (issue.entry.clone(), !issue.problem.is_empty()))
            .collect();
        assert_eq!(
            by_entry,
            vec![
                (Some("a".to_string()), true),
                (Some("b".to_string()), true),
                (Some("c".to_string()), true),
            ]
        );
        assert!(issues[2].problem.contains("docs/absent.md"));
    }

    #[test]
    fn behavior_entries_cover_no_pixels_and_ids_are_unique() {
        let root = proof_root();
        let mut behavior = pixel_entry(
            "keys",
            vec![region(SCENE, rect(0, 0, 1, 1))],
            Approval::PendingUserApproval,
        );
        behavior.kind = DifferenceKind::Behavior;
        let duplicate = pixel_entry("keys", Vec::new(), Approval::PendingUserApproval);
        let issues = problems(&ledger(vec![behavior, duplicate]).validate(root.path()));
        assert!(issues.iter().any(|problem| problem.contains("behavior")));
        assert!(issues.iter().any(|problem| problem.contains("duplicate")));
    }

    #[test]
    fn approvals_name_the_approver_and_date() {
        let root = proof_root();
        let entry = pixel_entry(
            "rounded-popup",
            Vec::new(),
            Approval::Approved {
                approver: " ".to_string(),
                date: "Dec 4".to_string(),
                regions: Vec::new(),
            },
        );
        let issues = problems(&ledger(vec![entry]).validate(root.path()));
        assert!(issues.iter().any(|problem| problem.contains("approver")));
        assert!(issues.iter().any(|problem| problem.contains("YYYY-MM-DD")));
    }

    #[test]
    fn the_schema_version_is_checked() {
        let root = proof_root();
        let mut wrong = ledger(Vec::new());
        wrong.schema_version = 2;
        assert_eq!(wrong.validate(root.path()).len(), 1);
    }

    #[test]
    fn the_seeded_ledger_holds_the_user_approved_entries() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // The ledger and the evidence it names live under docs/parity, which
        // the public export leaves out; the public repository keeps an
        // unrelated docs/ of its own, so only docs/parity says which tree
        // this is.
        if !root.join("docs/parity").is_dir() {
            return;
        }
        let path = root.join("docs/parity/captures/20261204-web-parity/known-differences.json");
        let ledger = KnownDifferenceLedger::load(&path).unwrap();
        assert_eq!(ledger.validate(&root), Vec::new());
        let approval = |date: &str| Approval::Approved {
            approver: "user".to_string(),
            date: date.to_string(),
            regions: Vec::new(),
        };
        let entries: Vec<(&str, DifferenceKind, &Approval)> = ledger
            .entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry.kind, &entry.approval))
            .collect();
        assert_eq!(
            entries,
            vec![(
                "rounded-popup-cuts-native-view-by-bounding-box",
                DifferenceKind::Pixels,
                &approval("2026-12-04")
            )]
        );
        // Regions come from a macOS pixel comparison; until then the
        // rounded-popup entry explains no pixel.
        assert!(ledger.entries[0].regions.is_empty());
    }

    // --- surface run-to-run identity ----------------------------------------

    #[test]
    fn surface_interiors_must_match_across_web_runs() {
        let first = solid(16, 8);
        let second = with_changed(solid(16, 8), &[(5, 5), (0, 0)]);
        assert_eq!(
            surface_repeat_difference(&first, &second, &[rect(4, 0, 6, 8)]).unwrap(),
            1
        );
        assert_eq!(
            surface_repeat_difference(&first, &first, &[rect(4, 0, 6, 8)]).unwrap(),
            0
        );
    }

    // --- settled polling ---------------------------------------------------

    struct ManualClock {
        now: Duration,
        sleeps: Vec<Duration>,
    }

    impl ManualClock {
        fn new() -> Self {
            Self {
                now: Duration::from_millis(5_000),
                sleeps: Vec::new(),
            }
        }
    }

    impl PollClock for ManualClock {
        fn now(&self) -> Duration {
            self.now
        }

        fn sleep(&mut self, duration: Duration) {
            self.sleeps.push(duration);
            self.now += duration;
        }
    }

    const POLICY: SettlePolicy = SettlePolicy {
        timeout: Duration::from_millis(1_000),
        interval: Duration::from_millis(100),
    };

    #[test]
    fn settled_polling_times_out_deterministically() {
        let mut clock = ManualClock::new();
        let mut reads = 0_u64;
        let error = poll_until_settled(&mut clock, POLICY, || {
            reads += 1;
            let mut unsettled = snapshot("web");
            unsettled.settled = false;
            unsettled.tick_us = reads;
            Ok(unsettled)
        })
        .unwrap_err();
        let timeout = error.downcast_ref::<SettleTimeout>().unwrap();
        assert_eq!(timeout.attempts, 11);
        assert_eq!(timeout.waited, Duration::from_millis(1_000));
        assert_eq!(timeout.last.tick_us, 11);
        assert_eq!(reads, 11);
        assert_eq!(clock.sleeps, vec![Duration::from_millis(100); 10]);
    }

    #[test]
    fn settled_polling_returns_the_first_settled_snapshot() {
        let mut clock = ManualClock::new();
        let mut reads = 0_u64;
        let settled = poll_until_settled(&mut clock, POLICY, || {
            reads += 1;
            let mut current = snapshot("web");
            current.settled = reads == 3;
            current.tick_us = reads;
            Ok(current)
        })
        .unwrap();
        assert_eq!(settled.tick_us, 3);
        assert_eq!(clock.sleeps.len(), 2);
    }

    #[test]
    fn settled_polling_stops_on_probe_errors_and_rejects_a_zero_interval() {
        let mut clock = ManualClock::new();
        let error = poll_until_settled(&mut clock, POLICY, || bail!("probe missing")).unwrap_err();
        assert!(format!("{error:#}").contains("probe missing"));
        assert!(clock.sleeps.is_empty());

        let zero = SettlePolicy {
            timeout: Duration::from_millis(10),
            interval: Duration::ZERO,
        };
        assert!(poll_until_settled(&mut clock, zero, || Ok(snapshot("web"))).is_err());
    }

    // --- end to end over files ----------------------------------------------

    struct SuiteFixture {
        directory: tempfile::TempDir,
        inputs: WebSuiteInputs,
    }

    fn write_capture(dir: &Path, snapshot: &ProbeSnapshot, image: Option<&image::RgbaImage>) {
        crate::write_pretty_json(&dir.join(format!("{SCENE}.json")), snapshot).unwrap();
        if let Some(image) = image {
            image.save(dir.join(format!("{SCENE}.png"))).unwrap();
        }
    }

    /// Web captures differ from Linux at `web_changes`; the editor surface's
    /// visible region is the left part of the content area.
    fn suite_fixture(
        web_changes: &[(u32, u32)],
        repeat_changes: &[(u32, u32)],
        entries: Vec<KnownDifference>,
    ) -> SuiteFixture {
        let directory = proof_root();
        let path = |name: &str| directory.path().join(name);
        for name in ["spec", "web", "web-repeat", "desktop", "mac"] {
            std::fs::create_dir_all(path(name)).unwrap();
        }
        crate::write_pretty_json(
            &path("spec").join(CAPTURE_SPEC_FILE),
            &capture_spec(template(&["editor"])),
        )
        .unwrap();

        let editor = surface("editor", [2.0, 0.0, 6.0, 4.0], vec![[2.0, 0.0, 3.0, 4.0]]);
        let mut web = snapshot("web");
        web.surfaces = vec![editor.clone()];
        let mut linux = snapshot("linux");
        linux.surfaces = vec![editor.clone()];
        let mut mac = snapshot("mac");
        mac.surfaces = vec![editor];

        write_capture(&path("desktop"), &linux, Some(&solid(16, 8)));
        write_capture(&path("mac"), &mac, None);
        write_capture(
            &path("web"),
            &web,
            Some(&with_changed(solid(16, 8), web_changes)),
        );
        let repeat = with_changed(with_changed(solid(16, 8), web_changes), repeat_changes);
        write_capture(&path("web-repeat"), &web, Some(&repeat));
        crate::write_pretty_json(&path("ledger.json"), &ledger(entries)).unwrap();

        let inputs = WebSuiteInputs {
            spec: path("spec"),
            web: path("web"),
            web_repeat: path("web-repeat"),
            desktop: path("desktop"),
            mac_geometry: Some(path("mac")),
            ledger: path("ledger.json"),
            root: directory.path().to_path_buf(),
            heatmaps: path("heatmaps"),
        };
        SuiteFixture { directory, inputs }
    }

    #[test]
    fn suite_passes_when_every_difference_is_declared_or_approved() {
        let regions = vec![region(SCENE, rect(12, 0, 4, 2))];
        let fixture = suite_fixture(
            // (5, 3) is inside the editor's visible region, (13, 1) inside
            // the approved entry.
            &[(5, 3), (13, 1)],
            &[],
            vec![pixel_entry(
                "rounded-popup",
                regions.clone(),
                approved(regions),
            )],
        );
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(report.passed, "{report:#?}");
        let pixels = report.scenes[0].pixels.as_ref().unwrap();
        assert_eq!(pixels.visual_diff.changed_pixels, 2);
        assert_eq!(
            pixels.visual_diff.thresholds,
            VisualDiffThresholds::default()
        );
        assert_eq!(pixels.classification.inside_declared_surfaces, 1);
        assert_eq!(
            pixels.classification.explained.get("rounded-popup"),
            Some(&1)
        );
        assert!(fixture
            .directory
            .path()
            .join("heatmaps")
            .join(format!("{SCENE}.png"))
            .exists());
    }

    #[test]
    fn suite_fails_on_an_unexplained_pixel() {
        let fixture = suite_fixture(&[(13, 6)], &[], Vec::new());
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert!(!report.scenes[0].passed);
        assert_eq!(
            report.scenes[0]
                .pixels
                .as_ref()
                .unwrap()
                .classification
                .unexplained,
            1
        );
    }

    #[test]
    fn suite_fails_when_surface_interiors_differ_between_web_runs() {
        let fixture = suite_fixture(&[], &[(5, 3)], Vec::new());
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert_eq!(
            report.scenes[0]
                .pixels
                .as_ref()
                .unwrap()
                .surface_repeat_changed,
            1
        );
    }

    #[test]
    fn suite_fails_on_ledger_issues_even_without_pixel_differences() {
        let fixture = suite_fixture(
            &[],
            &[],
            vec![pixel_entry(
                "rounded-popup",
                vec![region(SCENE, rect(0, 0, 8, 8))],
                approved(vec![region(SCENE, rect(0, 0, 4, 4))]),
            )],
        );
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert_eq!(report.ledger_issues.len(), 1);
        assert!(report.scenes[0].passed);
    }

    #[test]
    fn suite_fails_on_geometry_drift_against_mac() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        let mut mac = snapshot("mac");
        mac.elements[0].bounds[3] = 3.5;
        mac.surfaces = vec![surface(
            "editor",
            [2.0, 0.0, 6.0, 4.0],
            vec![[2.0, 0.0, 3.0, 4.0]],
        )];
        write_capture(fixture.inputs.mac_geometry.as_ref().unwrap(), &mac, None);
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert_eq!(report.scenes[0].geometry_vs_mac.as_ref().unwrap().len(), 1);
        assert!(report.scenes[0].geometry_vs_linux.is_empty());
    }

    #[test]
    fn suite_rejects_captures_of_the_wrong_size() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        solid(8, 4)
            .save(fixture.inputs.web.join(format!("{SCENE}.png")))
            .unwrap();
        solid(8, 4)
            .save(fixture.inputs.desktop.join(format!("{SCENE}.png")))
            .unwrap();
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        let error = report.scenes[0].error.as_deref().unwrap();
        assert!(error.contains("16x8"), "{error}");
    }

    #[test]
    fn suite_fails_when_the_web_capture_is_not_of_the_requested_scene() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        let mut web = snapshot("web");
        web.theme = "dark".to_string();
        web.surfaces = vec![surface(
            "editor",
            [2.0, 0.0, 6.0, 4.0],
            vec![[2.0, 0.0, 3.0, 4.0]],
        )];
        write_capture(&fixture.inputs.web, &web, None);
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        let subjects: Vec<&str> = report.scenes[0]
            .scene_state
            .iter()
            .map(|mismatch| mismatch.subject.as_str())
            .collect();
        assert_eq!(subjects, vec!["scene theme"]);
    }

    #[test]
    fn smoke_scenes_need_only_a_settled_web_capture() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        let mut smoke = template(&["editor"]);
        smoke.gate = Gate::Smoke;
        smoke.renderer = Renderer::Webgpu;
        crate::write_pretty_json(
            &fixture.inputs.spec.join(CAPTURE_SPEC_FILE),
            &capture_spec(smoke),
        )
        .unwrap();
        for dir in [
            &fixture.inputs.desktop,
            fixture.inputs.mac_geometry.as_ref().unwrap(),
            &fixture.inputs.web_repeat,
        ] {
            std::fs::remove_dir_all(dir).unwrap();
        }
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(report.passed, "{report:#?}");
        assert_eq!(report.scenes[0].gate, Gate::Smoke);
        assert!(report.scenes[0].pixels.is_none());
    }

    #[test]
    fn geometry_scenes_compare_no_pixels() {
        let fixture = suite_fixture(&[(13, 6)], &[], Vec::new());
        let mut geometry = template(&["editor"]);
        geometry.gate = Gate::Geometry;
        crate::write_pretty_json(
            &fixture.inputs.spec.join(CAPTURE_SPEC_FILE),
            &capture_spec(geometry),
        )
        .unwrap();
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(report.passed, "{report:#?}");
        assert!(report.scenes[0].pixels.is_none());
    }

    #[test]
    fn geometry_and_web_repeat_scenes_compare_whole_web_frames_only() {
        // Linux pixels differ at (13, 6) and are not compared; the second web
        // run differs at (1, 1), outside every surface.
        let fixture = suite_fixture(&[(13, 6)], &[(1, 1)], Vec::new());
        let mut ime = template(&["editor"]);
        ime.gate = Gate::GeometryAndWebRepeat;
        crate::write_pretty_json(
            &fixture.inputs.spec.join(CAPTURE_SPEC_FILE),
            &capture_spec(ime.clone()),
        )
        .unwrap();
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert!(report.scenes[0].pixels.is_none());
        assert_eq!(report.scenes[0].web_repeat_changed, Some(1));

        let steady = suite_fixture(&[(13, 6)], &[], Vec::new());
        crate::write_pretty_json(
            &steady.inputs.spec.join(CAPTURE_SPEC_FILE),
            &capture_spec(ime),
        )
        .unwrap();
        let report = run_web_suite(&steady.inputs).unwrap();
        assert!(report.passed, "{report:#?}");
        assert_eq!(report.scenes[0].web_repeat_changed, Some(0));
    }

    #[test]
    fn a_scene_that_cannot_be_compared_is_recorded_and_the_suite_goes_on() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        std::fs::remove_file(fixture.inputs.desktop.join(format!("{SCENE}.png"))).unwrap();
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        assert!(!report.scenes[0].passed);
        let error = report.scenes[0].error.as_deref().unwrap();
        assert!(error.contains(&format!("{SCENE}.png")), "{error}");
    }

    #[test]
    fn without_macos_geometry_nothing_passes_but_everything_else_is_compared() {
        let mut fixture = suite_fixture(&[], &[], Vec::new());
        fixture.inputs.mac_geometry = None;
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(!report.passed);
        let scene = &report.scenes[0];
        assert!(!scene.passed);
        assert_eq!(scene.geometry_vs_mac, None);
        assert!(scene.geometry_vs_linux.is_empty());
        assert_eq!(scene.pixels.as_ref().unwrap().classification.unexplained, 0);
        assert_eq!(scene.error, None);
    }

    /// `image` with the red channel of each pixel raised by its delta.
    fn shaded(mut image: image::RgbaImage, pixels: &[((u32, u32), u8)]) -> image::RgbaImage {
        for &((x, y), delta) in pixels {
            image.get_pixel_mut(x, y).0[0] += delta;
        }
        image
    }

    fn with_linux_tolerance(fixture: &SuiteFixture, template: SceneTemplate, linux: u8) {
        let mut spec = capture_spec(template);
        spec.pixel_tolerance = PixelTolerance { linux };
        crate::write_pretty_json(&fixture.inputs.spec.join(CAPTURE_SPEC_FILE), &spec).unwrap();
    }

    /// The suite's spec with `mac` as its macOS geometry tolerance, and
    /// the web capture's `content` element moved right by `shift` logical px
    /// (its left and right edges), in the first web run only.
    fn with_shifted_web_content(fixture: &SuiteFixture, mac: f32, shift: f32) {
        let mut spec = capture_spec(template(&["editor"]));
        spec.geometry_tolerance = GeometryTolerance { mac };
        crate::write_pretty_json(&fixture.inputs.spec.join(CAPTURE_SPEC_FILE), &spec).unwrap();
        let path = fixture.inputs.web.join(format!("{SCENE}.json"));
        let mut web: ProbeSnapshot = load_json(&path).unwrap();
        let content = web
            .elements
            .iter_mut()
            .find(|element| element.id == "content")
            .unwrap();
        content.bounds[0] += shift;
        crate::write_pretty_json(&path, &web).unwrap();
    }

    fn subjects(mismatches: &[GeometryMismatch]) -> Vec<&str> {
        mismatches
            .iter()
            .map(|mismatch| mismatch.subject.as_str())
            .collect()
    }

    #[test]
    fn the_mac_baseline_tolerates_its_edge_distance_and_no_more() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        with_shifted_web_content(&fixture, 0.05, 0.05);
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert!(
            report.scenes[0]
                .geometry_vs_mac
                .as_ref()
                .unwrap()
                .is_empty(),
            "{:?}",
            report.scenes[0].geometry_vs_mac
        );

        let fixture = suite_fixture(&[], &[], Vec::new());
        with_shifted_web_content(&fixture, 0.05, 0.06);
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert_eq!(
            subjects(report.scenes[0].geometry_vs_mac.as_ref().unwrap()),
            vec!["element content"]
        );
        assert!(!report.passed);
    }

    #[test]
    fn the_mac_geometry_tolerance_leaves_linux_and_web_run_to_run_exact() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        with_shifted_web_content(&fixture, 0.05, 0.05);
        let report = run_web_suite(&fixture.inputs).unwrap();
        let scene = &report.scenes[0];
        assert!(scene.geometry_vs_mac.as_ref().unwrap().is_empty());
        assert_eq!(subjects(&scene.geometry_vs_linux), vec!["element content"]);
        assert_eq!(
            subjects(&scene.geometry_web_repeat),
            vec!["element content"]
        );
        assert!(!report.passed);
    }

    #[test]
    fn the_linux_baseline_tolerates_its_channel_delta_and_no_more() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        with_linux_tolerance(&fixture, template(&["editor"]), 3);
        let web = shaded(solid(16, 8), &[((13, 6), 3), ((14, 6), 4)]);
        for dir in [&fixture.inputs.web, &fixture.inputs.web_repeat] {
            web.save(dir.join(format!("{SCENE}.png"))).unwrap();
        }
        let report = run_web_suite(&fixture.inputs).unwrap();
        let pixels = report.scenes[0].pixels.as_ref().unwrap();
        assert_eq!(pixels.visual_diff.thresholds.pixel_channel_delta, 3);
        assert_eq!(pixels.classification.changed, 1);
        assert_eq!(pixels.classification.unexplained, 1);
        assert_eq!(
            pixels.classification.unexplained_bounds,
            Some(rect(14, 6, 1, 1))
        );
        assert!(!report.passed);
    }

    #[test]
    fn web_run_to_run_stays_exact_under_a_linux_tolerance() {
        let fixture = suite_fixture(&[], &[], Vec::new());
        with_linux_tolerance(&fixture, template(&["editor"]), 3);
        // Inside the editor surface, one unit apart between the two web runs.
        shaded(solid(16, 8), &[((5, 3), 1)])
            .save(fixture.inputs.web_repeat.join(format!("{SCENE}.png")))
            .unwrap();
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert_eq!(
            report.scenes[0]
                .pixels
                .as_ref()
                .unwrap()
                .surface_repeat_changed,
            1
        );
        assert!(!report.passed);

        let mut whole_frame = template(&["editor"]);
        whole_frame.gate = Gate::GeometryAndWebRepeat;
        with_linux_tolerance(&fixture, whole_frame, 3);
        let report = run_web_suite(&fixture.inputs).unwrap();
        assert_eq!(report.scenes[0].web_repeat_changed, Some(1));
        assert!(!report.passed);
    }

    /// The desktops (Linux and macOS) show element `open-in` at logical
    /// (6, 3) 1x1, device (12, 6) 2x2; the web has no such element.
    fn desktop_only_element(fixture: &SuiteFixture) {
        let element = ProbeElement {
            id: "open-in".to_string(),
            bounds: [6.0, 3.0, 1.0, 1.0],
        };
        let editor = surface("editor", [2.0, 0.0, 6.0, 4.0], vec![[2.0, 0.0, 3.0, 4.0]]);
        for (platform, dir, image) in [
            ("linux", &fixture.inputs.desktop, Some(solid(16, 8))),
            ("mac", fixture.inputs.mac_geometry.as_ref().unwrap(), None),
        ] {
            let mut desktop = snapshot(platform);
            desktop.surfaces = vec![editor.clone()];
            desktop.elements.push(element.clone());
            write_capture(dir, &desktop, image.as_ref());
        }
    }

    #[test]
    fn an_approved_element_entry_explains_only_that_desktop_element() {
        // (13, 7) lies inside the element's box on Linux, (11, 7) just left of it.
        let fixture = suite_fixture(
            &[(13, 7), (11, 7)],
            &[],
            vec![element_entry(
                "open-in-control",
                "open-in",
                approved(Vec::new()),
            )],
        );
        desktop_only_element(&fixture);
        let report = run_web_suite(&fixture.inputs).unwrap();
        let scene = &report.scenes[0];
        assert!(scene.geometry_vs_linux.is_empty(), "{scene:#?}");
        assert_eq!(scene.geometry_vs_mac.as_deref(), Some(&[][..]));
        let explained: Vec<(&str, &str, &str)> = scene
            .geometry_explained
            .iter()
            .map(|explained| {
                (
                    explained.entry.as_str(),
                    explained.baseline.as_str(),
                    explained.mismatch.subject.as_str(),
                )
            })
            .collect();
        assert_eq!(
            explained,
            vec![
                ("open-in-control", "linux", "element open-in"),
                ("open-in-control", "mac", "element open-in"),
            ]
        );
        let pixels = &scene.pixels.as_ref().unwrap().classification;
        assert_eq!(pixels.explained.get("open-in-control"), Some(&1));
        assert_eq!(pixels.unexplained, 1);
        assert_eq!(pixels.unexplained_bounds, Some(rect(11, 7, 1, 1)));

        // Without the entry the element is a geometry mismatch.
        let bare = suite_fixture(&[], &[], Vec::new());
        desktop_only_element(&bare);
        let report = run_web_suite(&bare.inputs).unwrap();
        let subjects: Vec<&str> = report.scenes[0]
            .geometry_vs_linux
            .iter()
            .map(|mismatch| mismatch.subject.as_str())
            .collect();
        assert_eq!(subjects, vec!["element open-in"]);
    }

    #[test]
    fn a_pending_element_entry_explains_nothing() {
        let fixture = suite_fixture(
            &[(13, 7)],
            &[],
            vec![element_entry(
                "open-in-control",
                "open-in",
                Approval::PendingUserApproval,
            )],
        );
        desktop_only_element(&fixture);
        let report = run_web_suite(&fixture.inputs).unwrap();
        let scene = &report.scenes[0];
        assert_eq!(scene.geometry_vs_linux.len(), 1);
        assert!(scene.geometry_explained.is_empty());
        assert_eq!(scene.pixels.as_ref().unwrap().classification.unexplained, 1);
    }

    #[test]
    fn element_entries_name_one_element_on_desktop_baselines_and_no_regions() {
        let root = proof_root();
        assert_eq!(
            ledger(vec![element_entry("a", "open-in", approved(Vec::new()))]).validate(root.path()),
            Vec::new()
        );
        let mut unnamed = element_entry("b", " ", Approval::PendingUserApproval);
        unnamed.baselines.clear();
        let mut regioned = element_entry(
            "c",
            "open-in",
            approved(vec![region(SCENE, rect(0, 0, 1, 1))]),
        );
        regioned.regions = vec![region(SCENE, rect(0, 0, 1, 1))];
        let mut web_baseline = element_entry("d", "open-in", Approval::PendingUserApproval);
        web_baseline.baselines = vec!["web".to_string()];
        let mut stray = pixel_entry("e", Vec::new(), Approval::PendingUserApproval);
        stray.element = Some("open-in".to_string());
        let issues =
            problems(&ledger(vec![unnamed, regioned, web_baseline, stray]).validate(root.path()));
        for expected in [
            "names no element",
            "names no desktop baseline",
            "covers no capture regions",
            "baseline web",
            "only element entries name an element",
        ] {
            assert!(
                issues.iter().any(|issue| issue.contains(expected)),
                "{expected}: {issues:?}"
            );
        }
    }
}
