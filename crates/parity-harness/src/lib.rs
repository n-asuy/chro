use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use syn::visit::Visit as _;

pub const EXPECTED_PARENT_IDS: usize = 233;
pub const SCHEMA_VERSION: u32 = 1;

pub mod capture;
pub mod capture_spec;
pub mod desktop;
pub mod fixture;
pub mod server;
pub mod web;
pub mod web_suite;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BaselineManifest {
    pub schema_version: u32,
    pub source: SourceBaseline,
    pub destination: DestinationBaseline,
    pub dependencies: DependencyBaseline,
    pub contract: ContractBaseline,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceBaseline {
    pub repository: String,
    pub commit: String,
    pub desktop_version: String,
    pub server_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DestinationBaseline {
    pub repository: String,
    pub code_commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DependencyBaseline {
    pub vorpal_repository: String,
    pub vorpal_revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractBaseline {
    pub revision: String,
    pub fingerprint_sha256: String,
    pub components: Vec<ContractComponent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractComponent {
    pub path: String,
    pub git_object: String,
}

impl ContractBaseline {
    pub fn computed_fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        for component in &self.components {
            hasher.update(component.path.as_bytes());
            hasher.update(b" ");
            hasher.update(component.git_object.as_bytes());
            hasher.update(b"\n");
        }
        let digest = hasher.finalize();
        hex_digest(&digest)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ledger {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub contract_revision: String,
    pub entries: Vec<LedgerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LedgerEntry {
    pub id: String,
    pub scope: String,
    pub phase: String,
    pub owner: String,
    pub status: String,
    pub original_evidence: Vec<String>,
    pub gpui_evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceMap {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub entries: Vec<SourceMapEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceMapEntry {
    pub path: String,
    pub git_object: String,
    pub scope: String,
    pub parent_ids: Vec<String>,
    pub owner: String,
    pub status: String,
    pub original_evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractInventory {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub contract_revision: String,
    pub routes: Vec<ContractRoute>,
    pub source_files: Vec<ContractSourceFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractRoute {
    pub method: String,
    pub path: String,
    pub transport: String,
    pub handler: String,
    pub source: String,
    pub parent_ids: Vec<String>,
    pub request_body_type: Option<String>,
    pub response_body_type: Option<String>,
    pub path_type: Option<String>,
    pub query_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractSourceFile {
    pub path: String,
    pub git_object: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractCoverage {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub contract_revision: String,
    pub routes: Vec<ContractRouteCoverage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContractRouteCoverage {
    pub method: String,
    pub path: String,
    pub support: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreparedServerIdentity {
    pub schema_version: u32,
    pub source_commit: String,
    pub server_version: String,
    pub contract_revision: String,
    pub contract_fingerprint_sha256: String,
    pub binary_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CaptureManifest {
    pub schema_version: u32,
    pub baseline_commit: String,
    pub viewports: Vec<Viewport>,
    pub themes: Vec<String>,
    pub scales: Vec<f32>,
    pub interaction_states: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct VisualDiffThresholds {
    /// A pixel is changed when any RGBA channel differs by more than this
    /// byte-scale tolerance.
    pub pixel_channel_delta: u8,
    /// Mean absolute RGBA error, normalized to 0.0..=1.0.
    pub max_mean_absolute_error: f64,
    /// Maximum fraction of pixels classified as changed, in 0.0..=1.0.
    pub max_changed_pixel_ratio: f64,
}

impl Default for VisualDiffThresholds {
    fn default() -> Self {
        Self {
            pixel_channel_delta: 0,
            max_mean_absolute_error: 0.0,
            max_changed_pixel_ratio: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisualDiffReport {
    pub schema_version: u32,
    pub baseline: String,
    pub candidate: String,
    pub width: u32,
    pub height: u32,
    pub total_pixels: u64,
    pub changed_pixels: u64,
    pub changed_pixel_ratio: f64,
    pub mean_absolute_error: f64,
    pub max_channel_delta: u8,
    pub thresholds: VisualDiffThresholds,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub parent_ids: usize,
    pub missing: usize,
    pub partial: usize,
    pub parity: usize,
    pub blocked: usize,
    /// Deliberately not ported; the entry cites the product decision.
    pub superseded: usize,
    pub source_files: usize,
    pub typed_routes: usize,
    pub lossless_raw_routes: usize,
}

pub fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("decode {}", path.display()))
}

pub fn write_pretty_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut bytes = serde_json::to_vec_pretty(value).context("encode JSON")?;
    bytes.push(b'\n');
    std::fs::write(path, bytes).with_context(|| format!("write {}", path.display()))
}

/// Per-pixel comparison of two same-size RGBA captures. It is the single
/// comparator behind `visual-diff` and the web suite: callers that need the
/// positions of changed pixels read them here instead of re-implementing the
/// comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelDiff {
    width: u32,
    height: u32,
    pixel_channel_delta: u8,
    /// Largest RGBA channel delta per pixel, row-major.
    deltas: Vec<u8>,
    absolute_error: u128,
    max_channel_delta: u8,
}

impl PixelDiff {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn total_pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// Positions, row-major, of pixels whose largest channel delta exceeds
    /// the pixel channel tolerance.
    pub fn changed_positions(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let width = self.width as usize;
        self.deltas
            .iter()
            .enumerate()
            .filter(|(_, delta)| **delta > self.pixel_channel_delta)
            .map(move |(index, _)| ((index % width) as u32, (index / width) as u32))
    }

    pub fn changed_pixels(&self) -> u64 {
        self.deltas
            .iter()
            .filter(|delta| **delta > self.pixel_channel_delta)
            .count() as u64
    }

    /// Changed pixels in red (brighter for larger deltas) over a dimmed
    /// grayscale copy of the candidate.
    pub fn heatmap(&self, candidate: &image::RgbaImage) -> image::RgbaImage {
        let mut output = image::RgbaImage::new(self.width, self.height);
        for (index, delta) in self.deltas.iter().enumerate() {
            let x = (index % self.width as usize) as u32;
            let y = (index / self.width as usize) as u32;
            let pixel = if *delta > self.pixel_channel_delta {
                let red = 64 + (u16::from(*delta) * 191 / 255) as u8;
                image::Rgba([red, 0, 0, 255])
            } else {
                let candidate_pixel = candidate.get_pixel(x, y);
                let luminance = (u16::from(candidate_pixel[0]) * 77
                    + u16::from(candidate_pixel[1]) * 150
                    + u16::from(candidate_pixel[2]) * 29)
                    / 256;
                let shade = (luminance / 5) as u8;
                image::Rgba([shade, shade, shade, 255])
            };
            output.put_pixel(x, y, pixel);
        }
        output
    }

    pub fn report(
        &self,
        baseline: &Path,
        candidate: &Path,
        thresholds: VisualDiffThresholds,
    ) -> VisualDiffReport {
        let total_pixels = self.total_pixels();
        let changed_pixels = self.changed_pixels();
        let changed_pixel_ratio = changed_pixels as f64 / total_pixels as f64;
        let mean_absolute_error = self.absolute_error as f64 / (total_pixels as f64 * 4.0 * 255.0);
        let passed = mean_absolute_error <= thresholds.max_mean_absolute_error
            && changed_pixel_ratio <= thresholds.max_changed_pixel_ratio;
        VisualDiffReport {
            schema_version: SCHEMA_VERSION,
            baseline: baseline.display().to_string(),
            candidate: candidate.display().to_string(),
            width: self.width,
            height: self.height,
            total_pixels,
            changed_pixels,
            changed_pixel_ratio,
            mean_absolute_error,
            max_channel_delta: self.max_channel_delta,
            thresholds,
            passed,
        }
    }
}

/// Compare two decoded captures pixel by pixel without resampling. Requiring
/// identical dimensions is intentional: viewport, scale and window-chrome
/// drift are parity failures, not image-normalization concerns.
pub fn diff_pixels(
    baseline: &image::RgbaImage,
    candidate: &image::RgbaImage,
    pixel_channel_delta: u8,
) -> Result<PixelDiff> {
    if baseline.dimensions() != candidate.dimensions() {
        bail!(
            "capture dimensions differ: baseline={}x{}, candidate={}x{}",
            baseline.width(),
            baseline.height(),
            candidate.width(),
            candidate.height()
        );
    }
    if baseline.width() == 0 || baseline.height() == 0 {
        bail!("visual captures must not be empty");
    }
    let mut deltas = Vec::with_capacity(baseline.width() as usize * baseline.height() as usize);
    let mut absolute_error = 0_u128;
    let mut max_channel_delta = 0_u8;
    for (baseline_pixel, candidate_pixel) in baseline.pixels().zip(candidate.pixels()) {
        let mut pixel_delta = 0_u8;
        for channel in 0..4 {
            let delta = baseline_pixel[channel].abs_diff(candidate_pixel[channel]);
            absolute_error += u128::from(delta);
            pixel_delta = pixel_delta.max(delta);
        }
        max_channel_delta = max_channel_delta.max(pixel_delta);
        deltas.push(pixel_delta);
    }
    Ok(PixelDiff {
        width: baseline.width(),
        height: baseline.height(),
        pixel_channel_delta,
        deltas,
        absolute_error,
        max_channel_delta,
    })
}

/// Decode a capture as RGBA. `role` names it in errors ("baseline",
/// "candidate").
pub fn load_capture(path: &Path, role: &str) -> Result<image::RgbaImage> {
    Ok(image::open(path)
        .with_context(|| format!("decode {role} capture {}", path.display()))?
        .to_rgba8())
}

pub fn save_capture_image(path: &Path, image: &image::RgbaImage) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    image
        .save(path)
        .with_context(|| format!("write {}", path.display()))
}

/// Compare two capture files with [`diff_pixels`] and the given thresholds,
/// optionally writing a heatmap.
pub fn compare_visual_captures(
    baseline_path: &Path,
    candidate_path: &Path,
    heatmap_path: Option<&Path>,
    thresholds: VisualDiffThresholds,
) -> Result<VisualDiffReport> {
    for (name, value) in [
        (
            "max_mean_absolute_error",
            thresholds.max_mean_absolute_error,
        ),
        (
            "max_changed_pixel_ratio",
            thresholds.max_changed_pixel_ratio,
        ),
    ] {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            bail!("{name} must be a finite value in 0.0..=1.0");
        }
    }

    let baseline = load_capture(baseline_path, "baseline")?;
    let candidate = load_capture(candidate_path, "candidate")?;
    let diff = diff_pixels(&baseline, &candidate, thresholds.pixel_channel_delta)?;
    if let Some(path) = heatmap_path {
        save_capture_image(path, &diff.heatmap(&candidate)).context("write visual diff heatmap")?;
    }
    Ok(diff.report(baseline_path, candidate_path, thresholds))
}

pub fn extract_parent_ids(plan: &str) -> BTreeSet<String> {
    plan.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("| ")?;
            let candidate = rest.split('|').next()?.trim();
            is_parent_id(candidate).then(|| candidate.to_string())
        })
        .collect()
}

fn is_parent_id(candidate: &str) -> bool {
    let Some((prefix, number)) = candidate.rsplit_once('-') else {
        return false;
    };
    const PREFIXES: &[&str] = &[
        "CT", "APP", "UI", "WS", "PANE", "TASK", "RUN", "CONV", "CMP", "APR", "GIT", "DIFF",
        "MERGE", "FILE", "SEARCH", "SCM", "EDT", "KB", "SKILL", "GAL", "BROW", "TERM", "SET",
        "ONB", "DATA", "Q",
    ];
    PREFIXES.contains(&prefix)
        && number.len() == 2
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn generate_ledger(plan: &str, baseline: &BaselineManifest) -> Result<Ledger> {
    let ids = extract_parent_ids(plan);
    if ids.len() != EXPECTED_PARENT_IDS {
        bail!(
            "master plan contains {} parent IDs; expected {EXPECTED_PARENT_IDS}",
            ids.len()
        );
    }
    let entries = ids
        .into_iter()
        .map(|id| {
            let prefix = id.rsplit_once('-').map(|(prefix, _)| prefix).unwrap();
            LedgerEntry {
                scope: scope_for(&id).to_string(),
                phase: phase_for(prefix).to_string(),
                owner: owner_for(prefix).to_string(),
                status: "missing".to_string(),
                original_evidence: vec![format!(
                    "chro-orig@{}:{}",
                    baseline.source.commit,
                    source_root_for(prefix)
                )],
                gpui_evidence: Vec::new(),
                id,
            }
        })
        .collect();
    Ok(Ledger {
        schema_version: SCHEMA_VERSION,
        baseline_commit: baseline.source.commit.clone(),
        contract_revision: baseline.contract.revision.clone(),
        entries,
    })
}

/// Refresh generated ownership and source metadata without discarding verified
/// implementation progress for IDs that still exist in the master plan.
pub fn merge_ledger_progress(mut generated: Ledger, existing: Ledger) -> Result<Ledger> {
    if existing.schema_version != generated.schema_version {
        bail!(
            "cannot preserve ledger progress across schema versions {} and {}",
            existing.schema_version,
            generated.schema_version
        );
    }
    if existing.baseline_commit != generated.baseline_commit {
        bail!("cannot preserve ledger progress across different source baselines");
    }
    if existing.contract_revision != generated.contract_revision {
        bail!("cannot preserve ledger progress across different contract revisions");
    }

    let progress: BTreeMap<_, _> = existing
        .entries
        .into_iter()
        .map(|entry| (entry.id.clone(), entry))
        .collect();
    for entry in &mut generated.entries {
        if let Some(previous) = progress.get(&entry.id) {
            entry.status.clone_from(&previous.status);
            entry.gpui_evidence.clone_from(&previous.gpui_evidence);
        }
    }
    Ok(generated)
}

fn scope_for(id: &str) -> &'static str {
    if id.starts_with("TERM-") {
        "E"
    } else if id == "BROW-05" {
        "H"
    } else {
        "R"
    }
}

fn phase_for(prefix: &str) -> &'static str {
    match prefix {
        "CT" => "P1",
        "APP" => "P2/P8",
        "UI" | "WS" | "PANE" => "P2",
        "TASK" | "RUN" | "CMP" | "APR" => "P3",
        "CONV" => "P1/P3",
        "GIT" | "DIFF" | "MERGE" => "P4",
        "FILE" | "SEARCH" | "SCM" => "P5",
        "EDT" => "P5/P7",
        "KB" | "SKILL" | "GAL" => "P6",
        "BROW" | "TERM" => "P7",
        "SET" | "ONB" => "P8",
        "DATA" => "P1/P2",
        "Q" => "P0/P2/P6/P8",
        _ => "P0",
    }
}

fn owner_for(prefix: &str) -> &'static str {
    match prefix {
        "CT" => "server-contract/backend-client",
        "APP" => "app/os-integration",
        "UI" => "ui-core",
        "WS" | "PANE" => "workspace/workspace-view",
        "TASK" | "RUN" => "backend-client/chat-core/workspace",
        "CONV" | "CMP" | "APR" => "chat-core/chat-view",
        "GIT" | "DIFF" | "MERGE" => "backend-client/diff-view/files-view",
        "FILE" | "SEARCH" | "SCM" => "files-view",
        "EDT" => "editor-view",
        "KB" | "SKILL" => "knowledge-view",
        "GAL" => "gallery-view",
        "BROW" => "browser-view",
        "TERM" => "terminal-core/terminal-view",
        "SET" | "ONB" => "settings/settings-view",
        "DATA" => "backend-client/workspace/settings/local-api",
        "Q" => "parity-harness/all-owners",
        _ => "parity-harness",
    }
}

fn source_root_for(prefix: &str) -> &'static str {
    match prefix {
        "CT" | "DATA" => "crates/server",
        "APP" => "apps/desktop/src-tauri",
        "UI" => "apps/desktop/src/components/ui",
        "WS" | "PANE" => "apps/desktop/src/workspace-layout",
        "TASK" | "RUN" | "CONV" | "CMP" | "APR" => "apps/desktop/src/session",
        "GIT" | "DIFF" | "MERGE" => "crates/git",
        "FILE" | "SEARCH" | "SCM" | "EDT" => "apps/desktop/src/files",
        "KB" => "apps/desktop/src/cbase",
        "SKILL" => "apps/desktop/src/skills",
        "GAL" => "apps/desktop/src/gallery",
        "BROW" => "crates/browser",
        "TERM" => "destination-extension:terminal",
        "SET" => "apps/desktop/src/settings",
        "ONB" => "apps/desktop/src/onboarding",
        "Q" => "apps/desktop/src",
        _ => "apps/desktop/src",
    }
}

pub fn generate_source_map(original: &Path, baseline: &BaselineManifest) -> Result<SourceMap> {
    verify_original_checkout(original, baseline)?;
    let output = process::std_command("git")
        .args(["ls-tree", "-r", "--full-tree", &baseline.source.commit])
        .current_dir(original)
        .output()
        .context("run git ls-tree for source map")?;
    if !output.status.success() {
        bail!(
            "git ls-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8(output.stdout).context("git ls-tree returned non-UTF-8")?;
    let mut entries = Vec::new();
    for line in stdout.lines() {
        let Some((metadata, path)) = line.split_once('\t') else {
            bail!("unexpected git ls-tree row: {line}");
        };
        if !is_source_surface(path) {
            continue;
        }
        let git_object = metadata
            .split_whitespace()
            .nth(2)
            .context("git ls-tree row has no object id")?;
        let (parent_ids, owner) = classify_source(path);
        if parent_ids.is_empty() {
            bail!("source surface is not classified: {path}");
        }
        entries.push(SourceMapEntry {
            path: path.to_string(),
            git_object: git_object.to_string(),
            scope: "R".to_string(),
            parent_ids: parent_ids.into_iter().map(str::to_string).collect(),
            owner: owner.to_string(),
            status: "missing".to_string(),
            original_evidence: format!("git:{}:{path}", baseline.source.commit),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    if entries.is_empty() {
        bail!("source map is empty");
    }
    Ok(SourceMap {
        schema_version: SCHEMA_VERSION,
        baseline_commit: baseline.source.commit.clone(),
        entries,
    })
}

pub fn generate_contract_inventory(
    original: &Path,
    baseline: &BaselineManifest,
) -> Result<ContractInventory> {
    verify_revision_available(original, &baseline.source.commit)?;
    let tree = git_ls_tree(
        original,
        &baseline.source.commit,
        "crates/server/src/routes",
    )?;
    let mut routes = Vec::new();
    let mut source_files = Vec::new();
    for (path, git_object) in tree {
        if !path.ends_with(".rs") {
            continue;
        }
        let source = git_show_file(original, &baseline.source.commit, &path)?;
        let syntax = syn::parse_file(&source).with_context(|| format!("parse {path}"))?;
        let mut visitor = RouteVisitor {
            source_path: &path,
            function_name: None,
            routes: Vec::new(),
        };
        visitor.visit_file(&syntax);
        let shapes = handler_shapes(&syntax);
        let mut discovered_routes = visitor.routes;
        for route in &mut discovered_routes {
            if let Some(shape) = shapes.get(&route.handler) {
                route.request_body_type.clone_from(&shape.request_body_type);
                route
                    .response_body_type
                    .clone_from(&shape.response_body_type);
                route.path_type.clone_from(&shape.path_type);
                route.query_type.clone_from(&shape.query_type);
            }
        }
        if !discovered_routes.is_empty() {
            source_files.push(ContractSourceFile { path, git_object });
            routes.extend(discovered_routes);
        }
    }
    routes.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.method.cmp(&right.method))
            .then(left.handler.cmp(&right.handler))
    });
    let mut keys = BTreeSet::new();
    for route in &routes {
        let key = (route.method.clone(), route.path.clone());
        if !keys.insert(key) {
            bail!(
                "duplicate route in original router: {} {}",
                route.method,
                route.path
            );
        }
    }
    if routes.is_empty() {
        bail!("contract route inventory is empty");
    }
    Ok(ContractInventory {
        schema_version: SCHEMA_VERSION,
        baseline_commit: baseline.source.commit.clone(),
        contract_revision: baseline.contract.revision.clone(),
        routes,
        source_files,
    })
}

pub fn generate_contract_coverage() -> ContractCoverage {
    let mut routes: Vec<_> = server_contract::catalog()
        .routes
        .iter()
        .map(|route| ContractRouteCoverage {
            method: route.method.as_str().to_string(),
            path: route.path.clone(),
            support: match route.support_level() {
                server_contract::SupportLevel::Typed => "typed",
                server_contract::SupportLevel::LosslessRaw => "lossless_raw",
            }
            .to_string(),
        })
        .collect();
    routes.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.method.cmp(&right.method))
    });
    ContractCoverage {
        schema_version: SCHEMA_VERSION,
        baseline_commit: server_contract::SOURCE_COMMIT.to_string(),
        contract_revision: server_contract::CONTRACT_REV.to_string(),
        routes,
    }
}

struct RouteVisitor<'a> {
    source_path: &'a str,
    function_name: Option<String>,
    routes: Vec<ContractRoute>,
}

impl<'ast> syn::visit::Visit<'ast> for RouteVisitor<'_> {
    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        let previous = self.function_name.replace(function.sig.ident.to_string());
        syn::visit::visit_item_fn(self, function);
        self.function_name = previous;
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "route" && self.is_router_function() {
            self.capture_route(call);
        }
        syn::visit::visit_expr_method_call(self, call);
    }
}

impl RouteVisitor<'_> {
    fn is_router_function(&self) -> bool {
        matches!(
            self.function_name.as_deref(),
            Some("router" | "health_router" | "sessions_by_workspace_router")
        )
    }

    fn capture_route(&mut self, call: &syn::ExprMethodCall) {
        let mut arguments = call.args.iter();
        let Some(syn::Expr::Lit(path_expression)) = arguments.next() else {
            return;
        };
        let syn::Lit::Str(path_literal) = &path_expression.lit else {
            return;
        };
        let Some(handler_expression) = arguments.next() else {
            return;
        };
        let Some(prefix) = route_prefix(self.source_path, self.function_name.as_deref()) else {
            return;
        };
        let path = format!("{prefix}{}", path_literal.value());
        let mut methods = Vec::new();
        collect_route_methods(handler_expression, &mut methods);
        for (method, handler) in methods {
            self.routes.push(ContractRoute {
                method,
                parent_ids: contract_parent_ids(self.source_path, &path),
                transport: contract_transport(self.source_path, &path).to_string(),
                handler,
                source: self.source_path.to_string(),
                path: path.clone(),
                request_body_type: None,
                response_body_type: None,
                path_type: None,
                query_type: None,
            });
        }
    }
}

#[derive(Debug, Clone, Default)]
struct HandlerShape {
    request_body_type: Option<String>,
    response_body_type: Option<String>,
    path_type: Option<String>,
    query_type: Option<String>,
}

fn handler_shapes(file: &syn::File) -> BTreeMap<String, HandlerShape> {
    file.items
        .iter()
        .filter_map(|item| {
            let syn::Item::Fn(function) = item else {
                return None;
            };
            let mut shape = HandlerShape::default();
            for input in &function.sig.inputs {
                let syn::FnArg::Typed(argument) = input else {
                    continue;
                };
                shape.request_body_type = shape
                    .request_body_type
                    .or_else(|| named_generic_type(&argument.ty, "Json"))
                    .or_else(|| direct_type(&argument.ty, "Multipart"));
                shape.path_type = shape
                    .path_type
                    .or_else(|| named_generic_type(&argument.ty, "Path"));
                shape.query_type = shape
                    .query_type
                    .or_else(|| named_generic_type(&argument.ty, "Query"));
            }
            if let syn::ReturnType::Type(_, output) = &function.sig.output {
                shape.response_body_type = named_generic_type(output, "Json").or_else(|| {
                    Some(quote::ToTokens::to_token_stream(output.as_ref()).to_string())
                });
            }
            Some((function.sig.ident.to_string(), shape))
        })
        .collect()
}

fn named_generic_type(ty: &syn::Type, wrapper: &str) -> Option<String> {
    match ty {
        syn::Type::Path(path) => {
            for segment in &path.path.segments {
                if segment.ident == wrapper {
                    let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
                        return None;
                    };
                    return arguments.args.iter().find_map(|argument| {
                        let syn::GenericArgument::Type(inner) = argument else {
                            return None;
                        };
                        Some(quote::ToTokens::to_token_stream(inner).to_string())
                    });
                }
                if let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments {
                    for argument in &arguments.args {
                        if let syn::GenericArgument::Type(inner) = argument {
                            if let Some(found) = named_generic_type(inner, wrapper) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
            None
        }
        syn::Type::Group(group) => named_generic_type(&group.elem, wrapper),
        syn::Type::Paren(paren) => named_generic_type(&paren.elem, wrapper),
        syn::Type::Reference(reference) => named_generic_type(&reference.elem, wrapper),
        syn::Type::Tuple(tuple) => tuple
            .elems
            .iter()
            .find_map(|element| named_generic_type(element, wrapper)),
        _ => None,
    }
}

fn direct_type(ty: &syn::Type, name: &str) -> Option<String> {
    let syn::Type::Path(path) = ty else {
        return None;
    };
    path.path
        .segments
        .last()
        .filter(|segment| segment.ident == name)
        .map(|_| name.to_string())
}

fn route_prefix(source_path: &str, function_name: Option<&str>) -> Option<&'static str> {
    if (source_path == "crates/server/src/routes/mod.rs" && function_name == Some("health_router"))
        || (source_path == "crates/server/src/routes/rpc/sessions.rs"
            && function_name == Some("sessions_by_workspace_router"))
    {
        Some("")
    } else if source_path.starts_with("crates/server/src/routes/rpc/") {
        Some("/rpc")
    } else if matches!(
        source_path,
        "crates/server/src/routes/streams.rs"
            | "crates/server/src/routes/streams_browser.rs"
            | "crates/server/src/routes/streams_repo.rs"
    ) {
        Some("/streams")
    } else {
        None
    }
}

fn collect_route_methods(expression: &syn::Expr, methods: &mut Vec<(String, String)>) {
    const VERBS: &[&str] = &["get", "post", "put", "patch", "delete"];
    match expression {
        syn::Expr::Call(call) => {
            if let syn::Expr::Path(path) = call.func.as_ref() {
                if let Some(segment) = path.path.segments.last() {
                    let verb = segment.ident.to_string();
                    if VERBS.contains(&verb.as_str()) {
                        if let Some(handler) = call.args.first() {
                            methods.push((
                                verb.to_ascii_uppercase(),
                                quote::ToTokens::to_token_stream(handler).to_string(),
                            ));
                        }
                    }
                }
            }
        }
        syn::Expr::MethodCall(call) => {
            collect_route_methods(&call.receiver, methods);
            let method = call.method.to_string();
            if VERBS.contains(&method.as_str()) {
                if let Some(handler) = call.args.first() {
                    methods.push((
                        method.to_ascii_uppercase(),
                        quote::ToTokens::to_token_stream(handler).to_string(),
                    ));
                }
            }
        }
        syn::Expr::Group(group) => collect_route_methods(&group.expr, methods),
        syn::Expr::Paren(paren) => collect_route_methods(&paren.expr, methods),
        _ => {}
    }
}

fn contract_transport(source_path: &str, path: &str) -> &'static str {
    if source_path.contains("routes/streams")
        || source_path.ends_with("routes/rpc/workspace.rs")
        || path == "/rpc/events"
    {
        "websocket"
    } else {
        "http"
    }
}

fn contract_parent_ids(source_path: &str, path: &str) -> Vec<String> {
    let ids: &[&str] = if source_path.ends_with("routes/mod.rs") {
        &["CT-00"]
    } else if source_path.ends_with("rpc/projects.rs") {
        if path.ends_with("/search") {
            &["CT-01", "CT-11"]
        } else if path.ends_with("/media") {
            &["CT-01", "CT-12"]
        } else {
            &["CT-01"]
        }
    } else if source_path.ends_with("rpc/tasks.rs") {
        &["CT-02"]
    } else if source_path.ends_with("rpc/task_runs.rs") {
        &["CT-03"]
    } else if source_path.ends_with("rpc/sessions.rs")
        || source_path.ends_with("routes/streams.rs")
        || source_path.ends_with("rpc/workspace.rs")
    {
        &["CT-04"]
    } else if source_path.ends_with("rpc/approvals.rs") {
        &["CT-05"]
    } else if source_path.ends_with("rpc/merges.rs") {
        &["CT-06"]
    } else if source_path.ends_with("rpc/git.rs") {
        if path.contains("/task-runs/") {
            &["CT-08"]
        } else {
            &["CT-07"]
        }
    } else if source_path.ends_with("rpc/config.rs") {
        &["CT-09"]
    } else if source_path.ends_with("rpc/filesystem.rs") {
        &["CT-10"]
    } else if source_path.ends_with("rpc/images.rs") {
        &["CT-12"]
    } else if source_path.ends_with("rpc/cbase.rs") {
        &["CT-13"]
    } else if source_path.ends_with("rpc/skills.rs") {
        &["CT-14"]
    } else if source_path.ends_with("rpc/events.rs")
        || source_path.ends_with("routes/streams_browser.rs")
        || source_path.ends_with("routes/streams_repo.rs")
    {
        &["CT-15"]
    } else if source_path.ends_with("rpc/usage.rs") || source_path.ends_with("rpc/cli_status.rs") {
        &["CT-16"]
    } else if source_path.ends_with("rpc/developer.rs") {
        &["CT-17"]
    } else if source_path.ends_with("rpc/flags.rs") {
        &["CT-18"]
    } else {
        &["CT-00"]
    };
    ids.iter().map(|id| (*id).to_string()).collect()
}

fn git_ls_tree(original: &Path, revision: &str, directory: &str) -> Result<Vec<(String, String)>> {
    let output = process::std_command("git")
        .args(["ls-tree", "-r", "--full-tree", revision, "--", directory])
        .current_dir(original)
        .output()
        .with_context(|| format!("list {directory} at {revision}"))?;
    if !output.status.success() {
        bail!(
            "git ls-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8(output.stdout).context("git ls-tree returned non-UTF-8")?;
    stdout
        .lines()
        .map(|line| {
            let (metadata, path) = line
                .split_once('\t')
                .with_context(|| format!("unexpected git ls-tree row: {line}"))?;
            let git_object = metadata
                .split_whitespace()
                .nth(2)
                .context("git ls-tree row has no object id")?;
            Ok((path.to_string(), git_object.to_string()))
        })
        .collect()
}

fn git_show_file(original: &Path, revision: &str, path: &str) -> Result<String> {
    let output = process::std_command("git")
        .args(["show", &format!("{revision}:{path}")])
        .current_dir(original)
        .output()
        .with_context(|| format!("read {path} at {revision}"))?;
    if !output.status.success() {
        bail!(
            "git show failed for {path}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout).with_context(|| format!("{path} is not UTF-8"))
}

fn is_source_surface(path: &str) -> bool {
    path.starts_with("apps/desktop/src/")
        || path.starts_with("apps/desktop/src-tauri/src/")
        || path.starts_with("apps/desktop/src-tauri/capabilities/")
        || path.starts_with("apps/desktop/src-tauri/icons/")
        || path.starts_with("apps/desktop/assets/")
        || path.starts_with("apps/desktop/public/")
        || path.starts_with("apps/desktop/scripts/")
        || matches!(
            path,
            "apps/desktop/package.json"
                | "apps/desktop/src-tauri/Cargo.toml"
                | "apps/desktop/src-tauri/tauri.conf.json"
                | "apps/desktop/vite.config.ts"
        )
        || path.starts_with("apps/cli/src/")
        || path == "apps/cli/package.json"
        || (path.starts_with("crates/")
            && (path.contains("/src/") || path.ends_with("/Cargo.toml")))
}

fn classify_source(path: &str) -> (Vec<&'static str>, &'static str) {
    if path.starts_with("apps/desktop/src/workspace-layout/") {
        return (
            vec!["UI-09", "WS-10", "PANE-01"],
            "workspace/workspace-view",
        );
    }
    if path.starts_with("apps/desktop/src/session/") {
        return (
            vec!["TASK-01", "RUN-01", "CONV-01", "CMP-01", "APR-01"],
            "chat-core/chat-view",
        );
    }
    if path.starts_with("apps/desktop/src/files/") {
        return (
            vec!["FILE-01", "SEARCH-01", "SCM-01", "EDT-01"],
            "files-view/editor-view",
        );
    }
    if path.starts_with("apps/desktop/src/cbase/") {
        return (vec!["KB-01"], "knowledge-view");
    }
    if path.starts_with("apps/desktop/src/settings/") {
        return (vec!["SET-01", "SKILL-03"], "settings/settings-view");
    }
    if path.starts_with("apps/desktop/src/gallery/") {
        return (vec!["GAL-01"], "gallery-view");
    }
    if path.starts_with("apps/desktop/src/skills/") {
        return (vec!["SKILL-01"], "knowledge-view");
    }
    if path.starts_with("apps/desktop/src/onboarding/") {
        return (vec!["ONB-01"], "settings-view");
    }
    if path.starts_with("apps/desktop/src/components/ui/") {
        return (vec!["UI-05", "UI-06", "Q-03"], "ui-core");
    }
    if path.starts_with("apps/desktop/src/i18n/") {
        return (vec!["UI-16", "Q-04"], "ui-core");
    }
    if path.starts_with("apps/desktop/src/perf/") {
        return (
            vec!["Q-05", "Q-06", "Q-08", "Q-10"],
            "parity-harness/all-owners",
        );
    }
    if path.starts_with("apps/desktop/src/feedback/") {
        return (vec!["CT-18", "Q-12"], "settings-view");
    }
    if path.starts_with("apps/desktop/src/system/") || path.starts_with("apps/desktop/src-tauri/") {
        return (
            vec!["APP-01", "DATA-03", "Q-13", "Q-14"],
            "app/os-integration",
        );
    }
    if path.starts_with("apps/desktop/assets/") || path.starts_with("apps/desktop/public/") {
        return (vec!["APP-11", "UI-03", "UI-04"], "app/ui-core");
    }
    if path.starts_with("apps/desktop/scripts/")
        || matches!(
            path,
            "apps/desktop/package.json" | "apps/desktop/vite.config.ts"
        )
    {
        return (vec!["APP-11", "Q-14"], "app/release-pipeline");
    }
    if path.starts_with("apps/desktop/src/") {
        return (vec!["APP-01", "UI-01", "WS-01"], "app/workspace-view");
    }
    if path.starts_with("apps/cli/") {
        return (vec!["CT-19", "DATA-07"], "cli/server-contract");
    }
    if let Some(rest) = path.strip_prefix("crates/") {
        let crate_name = rest.split('/').next().unwrap_or_default();
        return match crate_name {
            "analytics" => (vec!["CT-18", "Q-11"], "backend-client/settings-view"),
            "approvals" => (vec!["CT-05", "APR-01"], "server-contract/chat-core"),
            "browser" => (vec!["CT-15", "BROW-01"], "browser-view"),
            "cbase" => (vec!["CT-13", "KB-01"], "knowledge-view"),
            "config" => (
                vec!["CT-09", "SET-01", "DATA-05"],
                "settings/server-contract",
            ),
            "conversation" => (vec!["CT-04", "CONV-01"], "server-contract/chat-core"),
            "db" => (vec!["DATA-01"], "chro-server"),
            "diff-stream" => (vec!["CT-03", "DIFF-02"], "server-contract/diff-view"),
            "events" => (vec!["CT-15", "DATA-04"], "server-contract/backend-client"),
            "executors" => (vec!["CT-03", "RUN-01", "APR-03", "DATA-02"], "chro-server"),
            "file-search-cache" => (vec!["CT-11", "SEARCH-01"], "backend-client/files-view"),
            "filesystem" | "napi-filesystem" => {
                (vec!["CT-10", "FILE-01"], "backend-client/files-view")
            }
            "git" => (
                vec!["CT-07", "CT-08", "GIT-01", "DIFF-01", "MERGE-01"],
                "backend-client/diff-view",
            ),
            "image" => (vec!["CT-12", "GAL-01"], "backend-client/gallery-view"),
            "local-runtime" | "runtime" => (vec!["RUN-05", "DATA-01", "DATA-02"], "chro-server"),
            "log-types" => (vec!["CONV-01", "DATA-02"], "server-contract/chat-core"),
            "server" => (
                vec!["CT-00", "DATA-01", "DATA-07"],
                "server-contract/backend-client",
            ),
            "skills" => (vec!["CT-14", "SKILL-01"], "knowledge-view"),
            "worktree" => (
                vec!["RUN-09", "GIT-01", "DATA-04"],
                "backend-client/workspace",
            ),
            _ => (vec!["CT-00"], "server-contract/backend-client"),
        };
    }
    (Vec::new(), "")
}

pub fn verify_original_checkout(original: &Path, baseline: &BaselineManifest) -> Result<()> {
    let output = process::std_command("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(original)
        .output()
        .context("run git rev-parse in original checkout")?;
    if !output.status.success() {
        bail!(
            "original path is not a readable Git checkout: {}",
            original.display()
        );
    }
    let head = String::from_utf8(output.stdout)
        .context("git rev-parse returned non-UTF-8")?
        .trim()
        .to_string();
    if head != baseline.source.commit {
        bail!(
            "original HEAD mismatch: expected {}, got {head}",
            baseline.source.commit
        );
    }
    Ok(())
}

pub fn verify_revision_available(original: &Path, revision: &str) -> Result<()> {
    let object = format!("{revision}^{{commit}}");
    let output = process::std_command("git")
        .args(["cat-file", "-e", &object])
        .current_dir(original)
        .output()
        .context("verify pinned original revision")?;
    if !output.status.success() {
        bail!(
            "original checkout {} does not contain pinned revision {revision}",
            original.display()
        );
    }
    Ok(())
}

pub fn prepare_server_identity(
    original: &Path,
    binary: &Path,
    baseline: &BaselineManifest,
) -> Result<PreparedServerIdentity> {
    // The hardened sidecar is built from a temporary detached worktree at the
    // baseline revision. The user's long-lived reference checkout may have
    // moved on, so identity preparation only requires that the pinned object
    // remains available; source-map generation still requires an exact HEAD.
    verify_revision_available(original, &baseline.source.commit)?;
    if !binary.is_file() {
        bail!("server binary not found: {}", binary.display());
    }
    let output = process::std_command(binary)
        .arg("--version")
        .output()
        .with_context(|| format!("run {} --version", binary.display()))?;
    if !output.status.success() {
        bail!(
            "server --version failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8(output.stdout).context("server --version is not UTF-8")?;
    let reported_version = stdout
        .split_whitespace()
        .last()
        .context("server --version returned no version token")?
        .trim_start_matches('v');
    if reported_version != baseline.source.server_version {
        bail!(
            "server version mismatch: expected {}, got {reported_version}",
            baseline.source.server_version
        );
    }
    Ok(PreparedServerIdentity {
        schema_version: SCHEMA_VERSION,
        source_commit: baseline.source.commit.clone(),
        server_version: baseline.source.server_version.clone(),
        contract_revision: baseline.contract.revision.clone(),
        contract_fingerprint_sha256: baseline.contract.fingerprint_sha256.clone(),
        binary_sha256: sha256_path(binary)?,
    })
}

fn sha256_path(path: &Path) -> Result<String> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok(hex_digest(&digest))
}

/// Validate the compiled contract without a historical checkout or ledger.
pub fn check_current_contract() -> Result<usize> {
    let catalog = server_contract::catalog();
    anyhow::ensure!(
        catalog.schema_version == SCHEMA_VERSION,
        "unsupported current contract schema"
    );
    anyhow::ensure!(
        catalog.contract_revision == server_contract::CONTRACT_REV,
        "current contract revision mismatch"
    );
    anyhow::ensure!(!catalog.routes.is_empty(), "current contract is empty");
    let mut keys = BTreeSet::new();
    for route in &catalog.routes {
        anyhow::ensure!(
            route.path.starts_with('/') && !route.handler.is_empty(),
            "incomplete current route {}",
            route.path
        );
        anyhow::ensure!(
            keys.insert((route.method.as_str(), &route.path)),
            "duplicate current route {} {}",
            route.method.as_str(),
            route.path
        );
    }
    Ok(keys.len())
}

pub fn check_workspace(
    root: &Path,
    plan_path: &Path,
    baseline_path: &Path,
    ledger_path: &Path,
    source_map_path: &Path,
    capture_path: &Path,
) -> Result<CheckReport> {
    let plan = std::fs::read_to_string(root.join(plan_path))
        .with_context(|| format!("read {}", root.join(plan_path).display()))?;
    let baseline: BaselineManifest = load_json(&root.join(baseline_path))?;
    let ledger: Ledger = load_json(&root.join(ledger_path))?;
    let source_map: SourceMap = load_json(&root.join(source_map_path))?;
    let capture: CaptureManifest = load_json(&root.join(capture_path))?;
    let contract_inventory: ContractInventory = load_json(&root.join(contract_inventory_path()))?;
    let contract_coverage: ContractCoverage = load_json(&root.join(contract_coverage_path()))?;

    validate_schema_versions(&baseline, &ledger, &source_map, &capture)?;
    validate_baseline(root, &baseline)?;
    let ids = extract_parent_ids(&plan);
    if ids.len() != EXPECTED_PARENT_IDS {
        bail!(
            "master plan contains {} parent IDs; expected {EXPECTED_PARENT_IDS}",
            ids.len()
        );
    }
    validate_ledger(root, &ids, &baseline, &ledger)?;
    validate_source_map(&ids, &baseline, &source_map)?;
    validate_capture(&baseline, &capture)?;
    validate_contract_inventory(&ids, &baseline, &contract_inventory)?;
    validate_contract_coverage(&contract_inventory, &contract_coverage)?;

    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in &ledger.entries {
        *counts.entry(&entry.status).or_default() += 1;
    }
    Ok(CheckReport {
        parent_ids: ids.len(),
        missing: *counts.get("missing").unwrap_or(&0),
        partial: *counts.get("partial").unwrap_or(&0),
        parity: *counts.get("parity").unwrap_or(&0),
        blocked: *counts.get("blocked").unwrap_or(&0),
        superseded: *counts.get("superseded").unwrap_or(&0),
        source_files: source_map.entries.len(),
        typed_routes: contract_coverage
            .routes
            .iter()
            .filter(|route| route.support == "typed")
            .count(),
        lossless_raw_routes: contract_coverage
            .routes
            .iter()
            .filter(|route| route.support == "lossless_raw")
            .count(),
    })
}

fn validate_schema_versions(
    baseline: &BaselineManifest,
    ledger: &Ledger,
    source_map: &SourceMap,
    capture: &CaptureManifest,
) -> Result<()> {
    for (name, version) in [
        ("baseline", baseline.schema_version),
        ("ledger", ledger.schema_version),
        ("source map", source_map.schema_version),
        ("capture manifest", capture.schema_version),
    ] {
        if version != SCHEMA_VERSION {
            bail!("{name} schema version {version} is unsupported");
        }
    }
    Ok(())
}

fn validate_baseline(root: &Path, baseline: &BaselineManifest) -> Result<()> {
    if baseline.source.commit.len() != 40
        || !baseline
            .source
            .commit
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        bail!("source commit must be a full 40-character Git object id");
    }
    if baseline.contract.components.is_empty() {
        bail!("contract fingerprint has no components");
    }
    let computed = baseline.contract.computed_fingerprint();
    if computed != baseline.contract.fingerprint_sha256 {
        bail!(
            "contract fingerprint mismatch: manifest has {}, computed {computed}",
            baseline.contract.fingerprint_sha256
        );
    }
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).context("read Cargo.lock")?;
    if !lock.contains(&baseline.dependencies.vorpal_revision) {
        bail!("Cargo.lock does not contain the pinned vorpal revision");
    }
    Ok(())
}

fn validate_ledger(
    root: &Path,
    ids: &BTreeSet<String>,
    baseline: &BaselineManifest,
    ledger: &Ledger,
) -> Result<()> {
    if ledger.baseline_commit != baseline.source.commit {
        bail!("ledger baseline commit does not match baseline manifest");
    }
    if ledger.contract_revision != baseline.contract.revision {
        bail!("ledger contract revision does not match baseline manifest");
    }
    let ledger_ids: BTreeSet<_> = ledger
        .entries
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    if ledger_ids.len() != ledger.entries.len() {
        bail!("ledger contains duplicate IDs");
    }
    if &ledger_ids != ids {
        let missing: Vec<_> = ids.difference(&ledger_ids).cloned().collect();
        let extra: Vec<_> = ledger_ids.difference(ids).cloned().collect();
        bail!("ledger ID drift; missing={missing:?}, extra={extra:?}");
    }
    for entry in &ledger.entries {
        validate_ledger_entry(root, entry)?;
    }
    Ok(())
}

fn validate_ledger_entry(root: &Path, entry: &LedgerEntry) -> Result<()> {
    if !matches!(entry.scope.as_str(), "R" | "H" | "E") {
        bail!("{} has invalid scope {}", entry.id, entry.scope);
    }
    if !matches!(
        entry.status.as_str(),
        "missing" | "partial" | "parity" | "blocked" | "superseded"
    ) {
        bail!("{} has invalid status {}", entry.id, entry.status);
    }
    if entry.phase.trim().is_empty() || entry.owner.trim().is_empty() {
        bail!("{} is missing phase or owner", entry.id);
    }
    if entry.original_evidence.is_empty() {
        bail!("{} has no original evidence", entry.id);
    }
    // A parity claim and a deliberate removal both have to point at a
    // repository artifact: the port itself, or the recorded decision.
    if matches!(entry.status.as_str(), "parity" | "superseded") {
        let evidence_paths = entry
            .gpui_evidence
            .iter()
            .flat_map(|evidence| evidence_repo_paths(evidence))
            .collect::<BTreeSet<_>>();
        if evidence_paths.is_empty() {
            bail!(
                "{} claims {} without a verifiable repository artifact",
                entry.id,
                entry.status
            );
        }
        for path in evidence_paths {
            let path = relocated_evidence_path(&path);
            if !root.join(&path).exists() {
                bail!(
                    "{} GPUI evidence references missing repository path {}",
                    entry.id,
                    path.display()
                );
            }
        }
    }
    if entry.id.starts_with("TERM-") && entry.scope != "E" {
        bail!("{} must remain destination extension scope E", entry.id);
    }
    Ok(())
}

// Keep immutable private evidence readable after the repository layout move.
fn relocated_evidence_path(path: &Path) -> PathBuf {
    for (previous, current) in [
        ("crates/app", "apps/desktop"),
        ("packaging", "apps/desktop/packaging"),
    ] {
        if let Ok(relative) = path.strip_prefix(previous) {
            return Path::new(current).join(relative);
        }
    }
    match path.to_str() {
        Some(".github/workflows/ci.yml") => ".github/workflows/check.yml".into(),
        Some(".github/workflows/release.yml") => ".github/workflows/desktop-release.yml".into(),
        _ => path.to_path_buf(),
    }
}

fn evidence_repo_paths(evidence: &str) -> Vec<PathBuf> {
    const PREFIXES: &[&str] = &[
        "apps/",
        "crates/",
        "docs/",
        "scripts/",
        "packaging/",
        ".github/",
        "Cargo.toml",
        "README.md",
    ];
    let mut paths = BTreeSet::new();
    for token in evidence.split_whitespace() {
        for prefix in PREFIXES {
            let Some(start) = token.find(prefix) else {
                continue;
            };
            let tail = &token[start..];
            let brace = tail.find('{');
            let end = brace.unwrap_or_else(|| {
                tail.find(|character: char| {
                    !(character.is_ascii_alphanumeric()
                        || matches!(character, '/' | '-' | '_' | '.'))
                })
                .unwrap_or(tail.len())
            });
            let before_pattern = &tail[..end];
            let mut candidate = before_pattern.trim_end_matches('/');
            if brace.is_some() && !before_pattern.ends_with('/') {
                candidate = candidate
                    .rsplit_once('/')
                    .map_or(candidate, |(parent, _)| parent);
            }
            if !candidate.is_empty() {
                paths.insert(PathBuf::from(candidate));
            }
        }
    }
    paths.into_iter().collect()
}

fn validate_source_map(
    ids: &BTreeSet<String>,
    baseline: &BaselineManifest,
    source_map: &SourceMap,
) -> Result<()> {
    if source_map.baseline_commit != baseline.source.commit {
        bail!("source map baseline commit does not match baseline manifest");
    }
    if source_map.entries.is_empty() {
        bail!("source map is empty");
    }
    let mut paths = BTreeSet::new();
    for entry in &source_map.entries {
        if !paths.insert(&entry.path) {
            bail!("source map contains duplicate path {}", entry.path);
        }
        if entry.parent_ids.is_empty() {
            bail!("source map path {} has no parent ID", entry.path);
        }
        for id in &entry.parent_ids {
            if !ids.contains(id) {
                bail!("source map path {} references unknown ID {id}", entry.path);
            }
        }
        if entry.owner.trim().is_empty() || entry.original_evidence.trim().is_empty() {
            bail!("source map path {} is missing owner/evidence", entry.path);
        }
    }
    Ok(())
}

fn validate_capture(baseline: &BaselineManifest, capture: &CaptureManifest) -> Result<()> {
    if capture.baseline_commit != baseline.source.commit {
        bail!("capture manifest baseline commit does not match baseline manifest");
    }
    let expected = [(1280, 800), (1502, 1009), (1728, 1117)];
    for (width, height) in expected {
        if !capture
            .viewports
            .iter()
            .any(|viewport| viewport.width == width && viewport.height == height)
        {
            bail!("capture manifest is missing viewport {width}x{height}");
        }
    }
    for theme in ["light", "dark"] {
        if !capture.themes.iter().any(|value| value == theme) {
            bail!("capture manifest is missing theme {theme}");
        }
    }
    for scale in [1.0_f32, 2.0_f32] {
        if !capture.scales.contains(&scale) {
            bail!("capture manifest is missing scale {scale}");
        }
    }
    if capture.interaction_states.is_empty() {
        bail!("capture manifest has no interaction states");
    }
    Ok(())
}

fn validate_contract_inventory(
    ids: &BTreeSet<String>,
    baseline: &BaselineManifest,
    inventory: &ContractInventory,
) -> Result<()> {
    if inventory.schema_version != SCHEMA_VERSION {
        bail!(
            "contract inventory schema version {} is unsupported",
            inventory.schema_version
        );
    }
    if inventory.baseline_commit != baseline.source.commit
        || inventory.contract_revision != baseline.contract.revision
    {
        bail!("contract inventory does not match the pinned baseline");
    }
    if inventory.routes.is_empty() || inventory.source_files.is_empty() {
        bail!("contract inventory has no routes or router source files");
    }
    let mut route_keys = BTreeSet::new();
    let mut covered_contract_families = BTreeSet::new();
    for route in &inventory.routes {
        if !matches!(
            route.method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
        ) {
            bail!(
                "route {} has invalid HTTP method {}",
                route.path,
                route.method
            );
        }
        if !route.path.starts_with('/') || route.handler.trim().is_empty() {
            bail!(
                "contract inventory has an incomplete route at {}",
                route.path
            );
        }
        if route.response_body_type.is_none() {
            bail!(
                "contract route {} {} has no captured response type",
                route.method,
                route.path
            );
        }
        if !matches!(route.transport.as_str(), "http" | "websocket") {
            bail!(
                "route {} has invalid transport {}",
                route.path,
                route.transport
            );
        }
        if !route_keys.insert((&route.method, &route.path)) {
            bail!("duplicate contract route {} {}", route.method, route.path);
        }
        for id in &route.parent_ids {
            if !ids.contains(id) || !id.starts_with("CT-") {
                bail!(
                    "route {} references invalid contract family {id}",
                    route.path
                );
            }
            covered_contract_families.insert(id.as_str());
        }
    }
    for number in 0..=18 {
        let id = format!("CT-{number:02}");
        if !covered_contract_families.contains(id.as_str()) {
            bail!("contract route inventory does not cover {id}");
        }
    }
    let mut sources = BTreeSet::new();
    for source in &inventory.source_files {
        if !sources.insert(&source.path) {
            bail!("duplicate contract router source {}", source.path);
        }
        if source.git_object.len() != 40
            || !source
                .git_object
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("router source {} has invalid Git object", source.path);
        }
    }
    Ok(())
}

fn validate_contract_coverage(
    inventory: &ContractInventory,
    coverage: &ContractCoverage,
) -> Result<()> {
    if coverage.schema_version != SCHEMA_VERSION
        || coverage.baseline_commit != inventory.baseline_commit
        || coverage.contract_revision != inventory.contract_revision
    {
        bail!("contract coverage does not match the generated inventory baseline");
    }
    let expected: BTreeSet<_> = inventory
        .routes
        .iter()
        .map(|route| (route.method.as_str(), route.path.as_str()))
        .collect();
    let actual: BTreeSet<_> = coverage
        .routes
        .iter()
        .map(|route| (route.method.as_str(), route.path.as_str()))
        .collect();
    if coverage.routes.len() != actual.len() {
        bail!("contract coverage contains duplicate routes");
    }
    if actual != expected {
        bail!("contract coverage route set has drifted from the original inventory");
    }
    for route in &coverage.routes {
        if !matches!(route.support.as_str(), "typed" | "lossless_raw") {
            bail!(
                "contract coverage has invalid support {} for {} {}",
                route.support,
                route.method,
                route.path
            );
        }
    }
    Ok(())
}

pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut output, "{byte:02x}").expect("write to String");
    }
    output
}

pub fn default_paths() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        PathBuf::from("docs/parity/baseline.json"),
        PathBuf::from("docs/parity/ledger.json"),
        PathBuf::from("docs/parity/source-map.json"),
        PathBuf::from("docs/parity/capture-manifest.json"),
    )
}

pub fn contract_inventory_path() -> PathBuf {
    PathBuf::from("crates/server-contract/data/contract-inventory.json")
}

pub fn contract_coverage_path() -> PathBuf {
    PathBuf::from("docs/parity/contract-coverage.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_catalog_parent_ids() {
        let plan = "| CT-00 | meta | value | target |\n| `CT` | `CT-00`〜`CT-19` | P1 |\n| TERM-04 | terminal | value | target |\n";
        assert_eq!(
            extract_parent_ids(plan),
            BTreeSet::from(["CT-00".to_string(), "TERM-04".to_string()])
        );
    }

    #[test]
    fn extracts_verifiable_paths_from_evidence_text() {
        assert_eq!(
            evidence_repo_paths(
                "apps/desktop/src/shell/mod.rs:42 and crates/ui-core/src/i18n/{en,ja}.json; docs/parity/baseline.json"
            ),
            vec![
                PathBuf::from("apps/desktop/src/shell/mod.rs"),
                PathBuf::from("crates/ui-core/src/i18n"),
                PathBuf::from("docs/parity/baseline.json"),
            ]
        );
    }

    #[test]
    fn contract_fingerprint_is_stable_and_order_sensitive() {
        let contract = ContractBaseline {
            revision: "test".into(),
            fingerprint_sha256: String::new(),
            components: vec![
                ContractComponent {
                    path: "a".into(),
                    git_object: "1".into(),
                },
                ContractComponent {
                    path: "b".into(),
                    git_object: "2".into(),
                },
            ],
        };
        assert_eq!(
            contract.computed_fingerprint(),
            "2951835de33689a441bfa61bc7af99b1f0305ca8ec0ab4dd508f14f57b27ca23"
        );
    }

    #[test]
    fn every_source_family_used_by_the_generator_is_classified() {
        for path in [
            "apps/desktop/src/session/view.tsx",
            "apps/desktop/src-tauri/src/lib.rs",
            "apps/desktop/assets/logo/icon.svg",
            "apps/cli/src/index.ts",
            "crates/server/src/lib.rs",
            "crates/executors/Cargo.toml",
        ] {
            assert!(is_source_surface(path));
            let (ids, owner) = classify_source(path);
            assert!(!ids.is_empty(), "{path}");
            assert!(!owner.is_empty(), "{path}");
        }
    }

    #[test]
    fn superseded_entries_must_cite_an_existing_decision_record() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("docs")).unwrap();
        std::fs::write(root.path().join("docs/decision.md"), "removed").unwrap();
        let entry = |gpui_evidence: &[&str]| LedgerEntry {
            id: "UI-02".into(),
            scope: "R".into(),
            phase: "P2".into(),
            owner: "ui-core".into(),
            status: "superseded".into(),
            original_evidence: vec!["original-source".into()],
            gpui_evidence: gpui_evidence.iter().map(|line| (*line).into()).collect(),
        };

        validate_ledger_entry(root.path(), &entry(&["Removed; see docs/decision.md"])).unwrap();
        for (previous, current) in [
            ("crates/app/src/main.rs", "apps/desktop/src/main.rs"),
            (
                "packaging/entitlements.plist",
                "apps/desktop/packaging/entitlements.plist",
            ),
            (".github/workflows/ci.yml", ".github/workflows/check.yml"),
            (
                ".github/workflows/release.yml",
                ".github/workflows/desktop-release.yml",
            ),
        ] {
            let current = root.path().join(current);
            std::fs::create_dir_all(current.parent().unwrap()).unwrap();
            std::fs::write(&current, "decision artifact").unwrap();
            validate_ledger_entry(root.path(), &entry(&[previous])).unwrap();
            std::fs::remove_file(current).unwrap();
            assert!(validate_ledger_entry(root.path(), &entry(&[previous])).is_err());
        }

        let unverifiable = validate_ledger_entry(root.path(), &entry(&["removed by decision"]))
            .unwrap_err()
            .to_string();
        assert!(unverifiable.contains("claims superseded without a verifiable"));
        let dangling = validate_ledger_entry(root.path(), &entry(&["see docs/missing.md"]))
            .unwrap_err()
            .to_string();
        assert!(dangling.contains("missing repository path docs/missing.md"));
    }

    #[test]
    fn ledger_refresh_preserves_status_and_gpui_evidence() {
        let generated = Ledger {
            schema_version: 1,
            baseline_commit: "source".into(),
            contract_revision: "contract".into(),
            entries: vec![LedgerEntry {
                id: "CT-00".into(),
                scope: "R".into(),
                phase: "P1".into(),
                owner: "new-owner".into(),
                status: "missing".into(),
                original_evidence: vec!["new-source".into()],
                gpui_evidence: Vec::new(),
            }],
        };
        let existing = Ledger {
            schema_version: 1,
            baseline_commit: "source".into(),
            contract_revision: "contract".into(),
            entries: vec![LedgerEntry {
                id: "CT-00".into(),
                scope: "R".into(),
                phase: "old-phase".into(),
                owner: "old-owner".into(),
                status: "partial".into(),
                original_evidence: vec!["old-source".into()],
                gpui_evidence: vec!["cargo test -p backend-client".into()],
            }],
        };

        let merged = merge_ledger_progress(generated, existing).unwrap();
        let entry = &merged.entries[0];
        assert_eq!(entry.phase, "P1");
        assert_eq!(entry.owner, "new-owner");
        assert_eq!(entry.original_evidence, ["new-source"]);
        assert_eq!(entry.status, "partial");
        assert_eq!(entry.gpui_evidence, ["cargo test -p backend-client"]);
    }

    #[test]
    fn route_visitor_extracts_chained_verbs_and_ignores_non_router_functions() {
        let syntax = syn::parse_file(
            r#"
                fn router() -> Router<State> {
                    Router::new().route("/items", get(list).post(create).layer(limit))
                }
                fn helper() {
                    Router::new().route("/ignored", delete(remove));
                }
            "#,
        )
        .unwrap();
        let mut visitor = RouteVisitor {
            source_path: "crates/server/src/routes/rpc/tasks.rs",
            function_name: None,
            routes: Vec::new(),
        };
        visitor.visit_file(&syntax);
        assert_eq!(visitor.routes.len(), 2);
        assert_eq!(visitor.routes[0].method, "GET");
        assert_eq!(visitor.routes[0].path, "/rpc/items");
        assert_eq!(visitor.routes[0].handler, "list");
        assert_eq!(visitor.routes[1].method, "POST");
        assert_eq!(visitor.routes[1].handler, "create");
    }

    #[test]
    fn visual_diff_is_exact_by_default_and_writes_a_heatmap() {
        let directory = tempfile::tempdir().unwrap();
        let baseline_path = directory.path().join("baseline.png");
        let candidate_path = directory.path().join("candidate.png");
        let heatmap_path = directory.path().join("artifacts/diff.png");
        let baseline = image::RgbaImage::from_pixel(2, 1, image::Rgba([10, 20, 30, 255]));
        let mut candidate = baseline.clone();
        candidate.put_pixel(1, 0, image::Rgba([10, 30, 30, 255]));
        baseline.save(&baseline_path).unwrap();
        candidate.save(&candidate_path).unwrap();

        let report = compare_visual_captures(
            &baseline_path,
            &candidate_path,
            Some(&heatmap_path),
            VisualDiffThresholds::default(),
        )
        .unwrap();

        assert_eq!(report.total_pixels, 2);
        assert_eq!(report.changed_pixels, 1);
        assert_eq!(report.max_channel_delta, 10);
        assert!((report.changed_pixel_ratio - 0.5).abs() < f64::EPSILON);
        assert!((report.mean_absolute_error - (10.0 / (2.0 * 4.0 * 255.0))).abs() < 1e-12);
        assert!(!report.passed);
        let heatmap = image::open(heatmap_path).unwrap();
        assert_eq!((heatmap.width(), heatmap.height()), (2, 1));
    }

    #[test]
    fn visual_diff_thresholds_allow_controlled_capture_noise() {
        let directory = tempfile::tempdir().unwrap();
        let baseline_path = directory.path().join("baseline.png");
        let candidate_path = directory.path().join("candidate.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([20, 20, 20, 255]))
            .save(&baseline_path)
            .unwrap();
        image::RgbaImage::from_pixel(1, 1, image::Rgba([22, 20, 20, 255]))
            .save(&candidate_path)
            .unwrap();

        let report = compare_visual_captures(
            &baseline_path,
            &candidate_path,
            None,
            VisualDiffThresholds {
                pixel_channel_delta: 2,
                max_mean_absolute_error: 0.01,
                max_changed_pixel_ratio: 0.0,
            },
        )
        .unwrap();

        assert_eq!(report.changed_pixels, 0);
        assert!(report.passed);
    }

    #[test]
    fn visual_diff_rejects_viewport_drift() {
        let directory = tempfile::tempdir().unwrap();
        let baseline_path = directory.path().join("baseline.png");
        let candidate_path = directory.path().join("candidate.png");
        image::RgbaImage::new(2, 1).save(&baseline_path).unwrap();
        image::RgbaImage::new(1, 2).save(&candidate_path).unwrap();

        let error = compare_visual_captures(
            &baseline_path,
            &candidate_path,
            None,
            VisualDiffThresholds::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("capture dimensions differ"));
    }
}
