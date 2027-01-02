use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const SKILL_FILE_NAME: &str = "SKILL.md";
const MAX_SELECTED_SKILLS: usize = 8;
const MAX_SKILL_BODY_BYTES: usize = 64 * 1024;
const MAX_MATERIALIZED_BYTES: usize = 192 * 1024;
/// A viewed `SKILL.md` is cut here.
const MAX_DOCUMENT_BYTES: usize = 256 * 1024;

#[derive(Debug, Error)]
pub enum SkillError {
    #[error("workspace path must be absolute")]
    WorkspacePathNotAbsolute,
    #[error("workspace path does not exist")]
    WorkspacePathMissing,
    #[error("workspace path must point to a directory")]
    WorkspacePathNotDirectory,
    #[error("too many selected skills; maximum is {max}")]
    TooManySelectedSkills { max: usize },
    #[error("selected skill not found: {0}")]
    SkillNotFound(String),
    #[error("materialized skills are too large; maximum is {max_bytes} bytes")]
    MaterializedTooLarge { max_bytes: usize },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    WorkspaceClaude,
    WorkspaceAgents,
    WorkspaceChro,
    UserClaude,
    UserAgents,
    UserCodex,
}

impl SkillSource {
    fn label(self) -> &'static str {
        match self {
            Self::WorkspaceClaude => "workspace:.claude/skills",
            Self::WorkspaceAgents => "workspace:.agents/skills",
            Self::WorkspaceChro => "workspace:skills",
            Self::UserClaude => "user:.claude/skills",
            Self::UserAgents => "user:.agents/skills",
            Self::UserCodex => "user:.codex/skills",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub source_label: String,
    pub source_path: String,
    pub base_dir: String,
    /// Absolute path to the skill package directory. Display paths above are
    /// relative for readability; this lets the UI open the folder on disk.
    pub abs_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub summary: SkillSummary,
    pub body: String,
}

/// A registered skill's `SKILL.md` as a reader shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDocument {
    pub summary: SkillSummary,
    /// The instructions below the frontmatter.
    pub body: String,
    /// The file is longer than what was read.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedSkills {
    pub prompt_block: String,
    pub skills: Vec<SkillSummary>,
    pub byte_size: usize,
}

#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    home_dir: Option<PathBuf>,
    /// Codex CLI config root. Honors `$CODEX_HOME`, otherwise `~/.codex`.
    /// Kept separate from `home_dir` because Codex lets users relocate it.
    codex_home: Option<PathBuf>,
}

impl SkillRegistry {
    pub fn new() -> Self {
        // Resolve the same user skill directory as `chro skill install`.
        let home_dir = ["HOME", "USERPROFILE"]
            .into_iter()
            .filter_map(std::env::var_os)
            .find(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::home_dir);
        let codex_home = resolve_codex_home(
            home_dir.as_deref(),
            std::env::var("CODEX_HOME").ok().as_deref(),
        );
        Self {
            home_dir,
            codex_home,
        }
    }

    pub fn with_home_dir(home_dir: Option<PathBuf>) -> Self {
        // Derive the Codex root from the injected home and ignore the ambient
        // `$CODEX_HOME` so tests stay hermetic regardless of the dev/CI env.
        let codex_home = resolve_codex_home(home_dir.as_deref(), None);
        Self {
            home_dir,
            codex_home,
        }
    }

    pub fn list(&self, workspace_path: Option<&Path>) -> Result<Vec<SkillSummary>, SkillError> {
        Ok(self
            .discover(workspace_path)?
            .into_iter()
            .map(|skill| skill.summary)
            .collect())
    }

    pub fn materialize(
        &self,
        workspace_path: Option<&Path>,
        selected_ids: &[String],
    ) -> Result<Option<MaterializedSkills>, SkillError> {
        let selected_ids = normalize_selected_ids(selected_ids);
        if selected_ids.is_empty() {
            return Ok(None);
        }
        if selected_ids.len() > MAX_SELECTED_SKILLS {
            return Err(SkillError::TooManySelectedSkills {
                max: MAX_SELECTED_SKILLS,
            });
        }

        let skills_by_id: HashMap<String, Skill> = self
            .discover(workspace_path)?
            .into_iter()
            .map(|skill| (skill.summary.id.clone(), skill))
            .collect();

        let mut selected = Vec::with_capacity(selected_ids.len());
        for id in selected_ids {
            let skill = skills_by_id
                .get(&id)
                .cloned()
                .ok_or_else(|| SkillError::SkillNotFound(id.clone()))?;
            selected.push(skill);
        }

        let mut block = String::from("<skills>\n");
        let mut summaries = Vec::with_capacity(selected.len());
        for skill in selected {
            summaries.push(skill.summary.clone());
            block.push_str(&format!(
                "<skill id=\"{}\" name=\"{}\" source=\"{}\">\n",
                escape_xml_attr(&skill.summary.id),
                escape_xml_attr(&skill.summary.name),
                escape_xml_attr(&skill.summary.source_label),
            ));
            block.push_str(&format!("Base directory: {}\n", skill.summary.base_dir));
            block.push_str("Instructions:\n");
            block.push_str(&truncate_on_boundary(&skill.body, MAX_SKILL_BODY_BYTES));
            if !block.ends_with('\n') {
                block.push('\n');
            }
            block.push_str("</skill>\n");
            if block.len() > MAX_MATERIALIZED_BYTES {
                return Err(SkillError::MaterializedTooLarge {
                    max_bytes: MAX_MATERIALIZED_BYTES,
                });
            }
        }
        block.push_str("</skills>\n");

        let byte_size = block.len();
        Ok(Some(MaterializedSkills {
            prompt_block: block,
            skills: summaries,
            byte_size,
        }))
    }

    /// The folders skills are registered in, in discovery order.
    fn roots(&self, workspace_path: Option<&Path>) -> Vec<RegistrationRoot> {
        let root =
            |source, anchor: &Path, below: &str, display_base: Option<&Path>| RegistrationRoot {
                source,
                anchor: anchor.to_path_buf(),
                below: below.split('/').map(str::to_owned).collect(),
                display_base: display_base.map(Path::to_path_buf),
            };
        let mut roots = Vec::new();
        if let Some(workspace) = workspace_path {
            roots.push(root(
                SkillSource::WorkspaceClaude,
                workspace,
                ".claude/skills",
                Some(workspace),
            ));
            roots.push(root(
                SkillSource::WorkspaceAgents,
                workspace,
                ".agents/skills",
                Some(workspace),
            ));
            roots.push(root(
                SkillSource::WorkspaceChro,
                workspace,
                "skills",
                Some(workspace),
            ));
        }
        if let Some(home) = &self.home_dir {
            roots.push(root(
                SkillSource::UserClaude,
                home,
                ".claude/skills",
                Some(home),
            ));
            roots.push(root(
                SkillSource::UserAgents,
                home,
                ".agents/skills",
                Some(home),
            ));
        }
        if let Some(codex_home) = &self.codex_home {
            // Display paths relative to home so a default `~/.codex` reads as
            // `.codex/skills/...`; a relocated `$CODEX_HOME` outside home falls
            // back to its absolute path, which is still informative.
            roots.push(root(
                SkillSource::UserCodex,
                codex_home,
                "skills",
                self.home_dir.as_deref(),
            ));
        }
        roots
    }

    /// The skills a reader may open with [`Self::document`]: the listed ones
    /// whose package passes the reader's checks, then the user's linked
    /// packages, which [`Self::list`] does not list and prompts never carry.
    /// Summaries only. A separate set so viewing never widens what is listed
    /// or sent.
    pub fn readable(&self, workspace_path: Option<&Path>) -> Result<Vec<SkillSummary>, SkillError> {
        if let Some(path) = workspace_path {
            validate_workspace_path(path)?;
        }
        let mut readable = Vec::new();
        for root in self.roots(workspace_path) {
            // Validate the registration path before enumerating it. Regular
            // discovery follows root links and reads unbounded files.
            let Some(folder) = real_folder(&root) else {
                continue;
            };
            let mut packages: Vec<PathBuf> = find_skill_files(&folder)?
                .into_iter()
                .filter_map(|file| {
                    file.parent()?
                        .strip_prefix(&folder)
                        .ok()
                        .map(Path::to_owned)
                })
                .collect();
            if root.is_user() {
                let first_link = packages.len();
                // Only immediate user package links are candidates. document()
                // validates the actual destination and file before reading.
                packages.extend(
                    fs::read_dir(&folder)?
                        .filter_map(Result::ok)
                        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
                        .map(|entry| PathBuf::from(entry.file_name())),
                );
                packages[first_link..].sort();
            }
            for package in packages {
                let key = if package.as_os_str().is_empty() {
                    normalize_path(&root.path())
                } else {
                    normalize_path(&package)
                };
                let id = format!("{}:{key}", root.source.label());
                if let Ok(mut document) = self.document(workspace_path, &id) {
                    // Descriptions can be inferred from the first paragraph.
                    // Prompts need only the name and location before the tap.
                    document.summary.description.clear();
                    readable.push(document.summary);
                }
            }
        }
        Ok(readable)
    }

    /// The `SKILL.md` of the registered skill `id`, read for viewing.
    ///
    /// The id names its registration folder and its package below it. A
    /// package discovery would list is read when every folder below the
    /// workspace, home or Codex home and the file itself are real entries,
    /// not symbolic links; the one link followed is a user's linked package
    /// ([`linked_package`]). An id cannot reach any other file on the host.
    /// Any refusal reads as not found.
    pub fn document(
        &self,
        workspace_path: Option<&Path>,
        id: &str,
    ) -> Result<SkillDocument, SkillError> {
        if let Some(path) = workspace_path {
            validate_workspace_path(path)?;
        }
        let not_found = || SkillError::SkillNotFound(id.to_owned());
        let (root, file) = self.locate(workspace_path, id).ok_or_else(not_found)?;
        let (raw, truncated) =
            read_bounded(&file.real, &file.metadata, MAX_DOCUMENT_BYTES).ok_or_else(not_found)?;
        let skill = skill_from_text(
            root.source,
            &file.spelled,
            &raw,
            &root.path(),
            root.display_base.as_deref(),
        );
        if skill.summary.id != id {
            return Err(not_found());
        }
        Ok(SkillDocument {
            summary: skill.summary,
            body: skill.body,
            truncated,
        })
    }

    /// The registration folder an id names and the `SKILL.md` a reader may open for it.
    fn locate(
        &self,
        workspace_path: Option<&Path>,
        id: &str,
    ) -> Option<(RegistrationRoot, SkillFile)> {
        let (root, package) = self.roots(workspace_path).into_iter().find_map(|root| {
            let package = id.strip_prefix(root.source.label())?.strip_prefix(':')?;
            Some((root, package.to_owned()))
        })?;
        let segments = package_segments(&package, &root.path())?;
        let file = registered_skill_file(&root, &segments).or_else(|| {
            match (segments.as_slice(), &self.home_dir) {
                ([name], Some(home)) => linked_package(&root, home, name),
                _ => None,
            }
        })?;
        Some((root, file))
    }

    fn discover(&self, workspace_path: Option<&Path>) -> Result<Vec<Skill>, SkillError> {
        if let Some(path) = workspace_path {
            validate_workspace_path(path)?;
        }

        let roots = self.roots(workspace_path);
        let mut skills = Vec::new();
        let mut seen = HashSet::new();
        for registration in roots {
            let (source, root) = (registration.source, registration.path());
            let display_base = registration.display_base;
            for skill_file in find_skill_files(&root)? {
                let skill = parse_skill_file(source, &skill_file, &root, display_base.as_deref())?;
                if seen.insert(skill.summary.id.clone()) {
                    skills.push(skill);
                }
            }
        }

        skills.sort_by(|a, b| {
            source_rank(a.summary.source)
                .cmp(&source_rank(b.summary.source))
                .then_with(|| a.summary.name.cmp(&b.summary.name))
                .then_with(|| a.summary.id.cmp(&b.summary.id))
        });

        Ok(skills)
    }
}

pub fn apply_materialized_skills(
    prompt: &str,
    materialized: Option<&MaterializedSkills>,
) -> String {
    match materialized {
        Some(skills) if !skills.prompt_block.trim().is_empty() => {
            format!(
                "{}\n{}",
                skills.prompt_block.trim_end(),
                prompt.trim_start()
            )
        }
        _ => prompt.to_string(),
    }
}

/// Resolve the Codex CLI config root, mirroring the Codex convention used
/// elsewhere in the workspace (`executors::cli_manifest::resolve_home`):
/// honor `$CODEX_HOME` when set and non-empty, otherwise fall back to
/// `<home>/.codex`. The env value is passed in (rather than read here) so the
/// resolution stays a pure, hermetically testable function.
fn resolve_codex_home(home: Option<&Path>, codex_home_env: Option<&str>) -> Option<PathBuf> {
    if let Some(value) = codex_home_env {
        if !value.trim().is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    home.map(|home| home.join(".codex"))
}

fn validate_workspace_path(path: &Path) -> Result<(), SkillError> {
    if !path.is_absolute() {
        return Err(SkillError::WorkspacePathNotAbsolute);
    }
    let metadata = fs::metadata(path).map_err(|_| SkillError::WorkspacePathMissing)?;
    if !metadata.is_dir() {
        return Err(SkillError::WorkspacePathNotDirectory);
    }
    Ok(())
}

fn find_skill_files(root: &Path) -> Result<Vec<PathBuf>, SkillError> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }

    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == SKILL_FILE_NAME)
            {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn parse_skill_file(
    source: SkillSource,
    skill_file: &Path,
    id_base: &Path,
    display_base: Option<&Path>,
) -> Result<Skill, SkillError> {
    let raw = fs::read_to_string(skill_file)?;
    Ok(skill_from_text(
        source,
        skill_file,
        &raw,
        id_base,
        display_base,
    ))
}

fn skill_from_text(
    source: SkillSource,
    skill_file: &Path,
    raw: &str,
    id_base: &Path,
    display_base: Option<&Path>,
) -> Skill {
    let (metadata, body) = split_frontmatter(raw);
    let base_dir = skill_file.parent().unwrap_or(skill_file);
    let fallback_name = base_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("skill")
        .to_string();
    let name = metadata
        .get("name")
        .cloned()
        .or_else(|| first_heading(body))
        .unwrap_or(fallback_name);
    let description = metadata
        .get("description")
        .cloned()
        .or_else(|| first_paragraph(body))
        .unwrap_or_default();
    let relative_id_path = base_dir
        .strip_prefix(id_base)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .unwrap_or(base_dir);
    let id = format!("{}:{}", source.label(), normalize_path(relative_id_path));
    let source_path = normalize_display_path(skill_file, display_base);
    let base_dir_display = normalize_display_path(base_dir, display_base);
    let source_label = source.label().to_string();
    let abs_dir = base_dir.to_string_lossy().to_string();

    Skill {
        summary: SkillSummary {
            id,
            name: name.trim().to_string(),
            description: description.trim().to_string(),
            source,
            source_label,
            source_path,
            base_dir: base_dir_display,
            abs_dir,
        },
        body: body.trim().to_string(),
    }
}

/// The folders from a registration folder down to a skill package, as an
/// id spells them: plain names only. A package directly in the registration
/// folder is spelled as that folder's own path.
fn package_segments(package: &str, root: &Path) -> Option<Vec<String>> {
    if package == normalize_path(root) {
        return Some(Vec::new());
    }
    let segments: Vec<String> = package.split('/').map(str::to_owned).collect();
    let plain = |segment: &String| {
        let mut components = Path::new(segment).components();
        matches!(components.next(), Some(std::path::Component::Normal(name)) if name == segment.as_str())
            && components.next().is_none()
            && !segment.contains('\\')
    };
    segments.iter().all(plain).then_some(segments)
}

/// A folder skills are registered in: a trusted anchor (the workspace, the
/// home folder, the Codex home) and the folders below it.
struct RegistrationRoot {
    source: SkillSource,
    anchor: PathBuf,
    below: Vec<String>,
    display_base: Option<PathBuf>,
}

impl RegistrationRoot {
    /// The folder as spelled, which ids and display paths are relative to.
    fn path(&self) -> PathBuf {
        let mut path = self.anchor.clone();
        path.extend(&self.below);
        path
    }

    fn is_user(&self) -> bool {
        matches!(
            self.source,
            SkillSource::UserClaude | SkillSource::UserAgents | SkillSource::UserCodex
        )
    }
}

/// A `SKILL.md` to read: as its id spells it, where it really is, and what
/// it was when checked.
struct SkillFile {
    spelled: PathBuf,
    real: PathBuf,
    metadata: fs::Metadata,
}

/// The registration folder resolved, when every folder below its anchor
/// (`.claude` and `skills` alike) is a real folder, not a symbolic link.
fn real_folder(root: &RegistrationRoot) -> Option<PathBuf> {
    let mut folder = fs::canonicalize(&root.anchor).ok()?;
    for step in &root.below {
        folder.push(step);
        if !fs::symlink_metadata(&folder).ok()?.file_type().is_dir() {
            return None;
        }
    }
    Some(folder)
}

/// The skill file of a package as discovery would find it, with no symbolic
/// link anywhere below the anchor: not the registration folder, not a folder
/// on the way to it, not the package, not the file.
fn registered_skill_file(root: &RegistrationRoot, segments: &[String]) -> Option<SkillFile> {
    let mut folder = real_folder(root)?;
    for segment in segments {
        folder.push(segment);
        if !fs::symlink_metadata(&folder).ok()?.file_type().is_dir() {
            return None;
        }
    }
    real_skill_file(&folder).map(|(real, metadata)| {
        let mut spelled = root.path();
        spelled.extend(segments);
        SkillFile {
            spelled: spelled.join(SKILL_FILE_NAME),
            real,
            metadata,
        }
    })
}

/// `folder`'s `SKILL.md` when it is a real file that resolves to itself.
fn real_skill_file(folder: &Path) -> Option<(PathBuf, fs::Metadata)> {
    let file = folder.join(SKILL_FILE_NAME);
    let metadata = fs::symlink_metadata(&file).ok()?;
    (metadata.file_type().is_file() && fs::canonicalize(&file).ok()? == file)
        .then_some((file, metadata))
}

/// Where a package may live for a link to name it: `<name>` directly in one
/// of these folders.
const KNOWN_PLACEMENTS: [[&str; 2]; 3] = [
    [".claude", "skills"],
    [".agents", "skills"],
    [".codex", "skills"],
];

/// A user's package installed as a link (`~/.agents/skills/<name>` to a
/// checkout's `.claude/skills/<name>`), for reading only. Followed when:
/// the registration folder is a user's and lies in the home folder, with no
/// link below the anchor; `<name>` directly in it is a link; the link points,
/// in one step, to a real folder of the same name directly in a known skills
/// folder inside the home folder, with no link anywhere on its path (a link
/// to a link, or through one, is refused); and that folder's `SKILL.md` is
/// a real file. Workspace registration folders never follow links.
fn linked_package(root: &RegistrationRoot, home: &Path, name: &str) -> Option<SkillFile> {
    if !root.is_user() || package_segments(name, &root.path())?.len() != 1 {
        return None;
    }
    let spelled_home = home;
    let home = fs::canonicalize(home).ok()?;
    let folder = real_folder(root)?;
    if !folder.starts_with(&home) {
        return None;
    }
    let link = folder.join(name);
    if !fs::symlink_metadata(&link).ok()?.file_type().is_symlink() {
        return None;
    }
    let target = lexically_normal(&folder.join(fs::read_link(&link).ok()?))?;
    let target = match target.strip_prefix(spelled_home) {
        Ok(rest) if !target.starts_with(&home) => home.join(rest),
        _ => target,
    };
    let steps: Vec<&std::ffi::OsStr> = target.strip_prefix(&home).ok()?.iter().collect();
    let placed = steps.len() >= 3
        && steps[steps.len() - 1] == name
        && KNOWN_PLACEMENTS.iter().any(|[dot, skills]| {
            steps[steps.len() - 3] == *dot && steps[steps.len() - 2] == *skills
        });
    if !placed
        || fs::canonicalize(&target).ok()? != target
        || fs::canonicalize(&link).ok()? != target
        || !fs::symlink_metadata(&target).ok()?.file_type().is_dir()
    {
        return None;
    }
    let (real, metadata) = real_skill_file(&target)?;
    Some(SkillFile {
        spelled: root.path().join(name).join(SKILL_FILE_NAME),
        real,
        metadata,
    })
}

/// `path` with `.` dropped and `..` applied, without touching the disk; None
/// when `..` would climb above the root.
fn lexically_normal(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            other => normal.push(other.as_os_str()),
        }
    }
    Some(normal)
}

/// At most `limit` bytes of the file checked as `checked`, cut on a character
/// boundary, and whether there was more. None when the file opened is not the
/// one checked (it was swapped for a link in between) or is not text.
fn read_bounded(path: &Path, checked: &fs::Metadata, limit: usize) -> Option<(String, bool)> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || !same_file(&opened, checked) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if truncated && error.utf8_error().error_len().is_none() => {
            let valid = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()?
        }
        Err(_) => return None,
    };
    Some((text, truncated))
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn split_frontmatter(raw: &str) -> (HashMap<String, String>, &str) {
    let Some((yaml, body)) = document::frontmatter::split(raw) else {
        return (HashMap::new(), raw);
    };
    let metadata = document::frontmatter::parse_mapping(yaml)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.as_str()?.to_owned(), value.as_str()?.to_owned())))
        .collect();
    (metadata, body)
}

fn first_heading(body: &str) -> Option<String> {
    body.lines()
        .find_map(|line| line.strip_prefix("# ").map(str::trim))
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

fn first_paragraph(body: &str) -> Option<String> {
    let mut paragraph = String::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if trimmed.starts_with('#') || trimmed.starts_with("---") {
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(trimmed);
        if paragraph.len() >= 180 {
            break;
        }
    }
    if paragraph.is_empty() {
        None
    } else {
        Some(truncate_on_boundary(&paragraph, 180))
    }
}

fn normalize_selected_ids(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for id in ids {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            normalized.push(trimmed.to_string());
        }
    }
    normalized
}

fn normalize_display_path(path: &Path, base: Option<&Path>) -> String {
    if let Some(base) = base {
        if let Ok(relative) = path.strip_prefix(base) {
            return normalize_path(relative);
        }
    }
    normalize_path(path)
}

fn normalize_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn truncate_on_boundary(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[truncated]", &value[..end])
}

fn escape_xml_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn source_rank(source: SkillSource) -> usize {
    match source {
        SkillSource::WorkspaceClaude => 0,
        SkillSource::WorkspaceAgents => 1,
        SkillSource::WorkspaceChro => 2,
        SkillSource::UserClaude => 3,
        SkillSource::UserAgents => 4,
        SkillSource::UserCodex => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn skill_metadata_uses_yaml_and_complete_delimiter_lines() {
        let (metadata, body) = split_frontmatter("---\r\nname: Example\r\ndescription: >-\r\n  First line\r\n  second line\r\n---\r\n# Body");
        assert_eq!(
            metadata.get("description").map(String::as_str),
            Some("First line second line")
        );
        assert_eq!(body, "# Body");
        let invalid = "---\nname: Example\n---suffix\nBody";
        assert_eq!(split_frontmatter(invalid), (HashMap::new(), invalid));
    }

    fn write_skill(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel).join(SKILL_FILE_NAME);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn discovers_workspace_and_user_skills() {
        let workspace = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        write_skill(
            workspace.path(),
            ".claude/skills/release",
            "---\nname: release-train\ndescription: Release work\n---\n# Body\nDo release work.",
        );
        write_skill(
            home.path(),
            ".agents/skills/docs",
            "# Docs\nWrite documentation well.",
        );

        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let skills = registry.list(Some(workspace.path())).unwrap();

        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].name, "release-train");
        assert_eq!(skills[0].description, "Release work");
        assert!(skills[0].id.contains("workspace:.claude/skills"));
        assert_eq!(skills[1].name, "Docs");
        assert!(skills[1].id.contains("user:.agents/skills"));
    }

    #[test]
    fn exposes_absolute_package_directory() {
        let workspace = TempDir::new().unwrap();
        write_skill(
            workspace.path(),
            ".claude/skills/release",
            "---\nname: release\ndescription: Release work\n---\n# Body\nDo release work.",
        );

        let registry = SkillRegistry::with_home_dir(None);
        let skills = registry.list(Some(workspace.path())).unwrap();

        let release = skills.iter().find(|skill| skill.name == "release").unwrap();
        let expected = workspace.path().join(".claude/skills/release");
        assert_eq!(Path::new(&release.abs_dir), expected);
        // Display path stays relative for readability.
        assert_eq!(release.base_dir, ".claude/skills/release");
    }

    #[test]
    fn materializes_selected_skills_in_requested_order() {
        let workspace = TempDir::new().unwrap();
        write_skill(workspace.path(), ".claude/skills/a", "# A\nFirst skill.");
        write_skill(workspace.path(), ".claude/skills/b", "# B\nSecond skill.");

        let registry = SkillRegistry::with_home_dir(None);
        let skills = registry.list(Some(workspace.path())).unwrap();
        let b = skills.iter().find(|skill| skill.name == "B").unwrap();
        let a = skills.iter().find(|skill| skill.name == "A").unwrap();
        let materialized = registry
            .materialize(
                Some(workspace.path()),
                &[b.id.clone(), String::new(), a.id.clone(), b.id.clone()],
            )
            .unwrap()
            .unwrap();

        assert!(
            materialized.prompt_block.find("name=\"B\"").unwrap()
                < materialized.prompt_block.find("name=\"A\"").unwrap()
        );
        assert_eq!(materialized.prompt_block.matches("name=\"B\"").count(), 1);
        let prompt = apply_materialized_skills("Do it", Some(&materialized));
        assert!(prompt.starts_with("<skills>"));
        assert!(prompt.ends_with("Do it"));
    }

    #[test]
    fn resolve_codex_home_honors_env_then_falls_back() {
        let home = Path::new("/home/dev");

        assert_eq!(
            resolve_codex_home(Some(home), Some("/custom/codex")),
            Some(PathBuf::from("/custom/codex")),
            "non-empty CODEX_HOME wins"
        );
        assert_eq!(
            resolve_codex_home(Some(home), Some("   ")),
            Some(home.join(".codex")),
            "blank CODEX_HOME falls back to ~/.codex"
        );
        assert_eq!(
            resolve_codex_home(Some(home), None),
            Some(home.join(".codex")),
            "unset CODEX_HOME falls back to ~/.codex"
        );
        assert_eq!(
            resolve_codex_home(None, None),
            None,
            "no home and no env yields no Codex root"
        );
    }

    #[test]
    fn documents_read_only_the_registered_skill_of_an_id() {
        let workspace = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        // Two skills share a name: each id reads its own file.
        write_skill(
            workspace.path(),
            ".claude/skills/demo-review",
            "---\nname: demo-review\ndescription: 確認する\n---\n# 手順\nワークスペースの手順。",
        );
        write_skill(
            home.path(),
            ".agents/skills/demo-review",
            "---\nname: demo-review\n---\n# 手順\nホームの手順。",
        );
        write_skill(
            home.path(),
            ".claude/skills/group/nested",
            "# Nested\nInside a group.",
        );
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let listed = registry.list(Some(workspace.path())).unwrap();
        assert_eq!(listed.len(), 3);
        for summary in &listed {
            let document = registry
                .document(Some(workspace.path()), &summary.id)
                .unwrap();
            assert_eq!(&document.summary, summary);
            assert!(!document.truncated);
        }
        let ours = &listed[0];
        assert_eq!(ours.id, "workspace:.claude/skills:demo-review");
        let document = registry.document(Some(workspace.path()), &ours.id).unwrap();
        assert_eq!(document.body, "# 手順\nワークスペースの手順。");
        let home_id = "user:.agents/skills:demo-review";
        assert_eq!(
            registry
                .document(Some(workspace.path()), home_id)
                .unwrap()
                .body,
            "# 手順\nホームの手順。"
        );
        // A workspace id needs the workspace it names.
        assert!(matches!(
            registry.document(None, &ours.id),
            Err(SkillError::SkillNotFound(_))
        ));
    }

    #[test]
    fn documents_refuse_ids_that_leave_their_registration_folder() {
        let workspace = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        write_skill(
            outside.path(),
            "secret",
            "# Secret\nNot a registered skill.",
        );
        fs::write(outside.path().join("notes.md"), "# Notes").unwrap();
        write_skill(
            workspace.path(),
            ".claude/skills/real",
            "# Real\nRegistered.",
        );
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let refused = [
            "workspace:.claude/skills:../../../secret".to_owned(),
            "workspace:.claude/skills:real/..".to_owned(),
            "workspace:.claude/skills:./real".to_owned(),
            "workspace:.claude/skills:real/".to_owned(),
            "workspace:.claude/skills:".to_owned(),
            "workspace:.claude/skills:real\\..".to_owned(),
            format!(
                "workspace:.claude/skills:{}",
                outside.path().join("secret").display()
            ),
            "workspace:.claude/skills/real".to_owned(),
            "elsewhere:real".to_owned(),
            "real".to_owned(),
            "workspace:.claude/skills:linked".to_owned(),
            "workspace:.claude/skills:file-link".to_owned(),
            "workspace:.claude/skills:via/secret".to_owned(),
        ];
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let skills = workspace.path().join(".claude/skills");
            // A linked package, a linked file and a linked folder on the way.
            symlink(outside.path().join("secret"), skills.join("linked")).unwrap();
            fs::create_dir_all(skills.join("file-link")).unwrap();
            symlink(
                outside.path().join("secret/SKILL.md"),
                skills.join("file-link/SKILL.md"),
            )
            .unwrap();
            symlink(outside.path(), skills.join("via")).unwrap();
            assert_eq!(
                registry.list(Some(workspace.path())).unwrap().len(),
                1,
                "discovery does not follow the links either"
            );
        }
        for id in &refused {
            assert!(
                matches!(
                    registry.document(Some(workspace.path()), id),
                    Err(SkillError::SkillNotFound(_))
                ),
                "{id}"
            );
        }
        assert!(registry
            .document(Some(workspace.path()), "workspace:.claude/skills:real")
            .is_ok());
    }

    /// A home whose `.agents/skills/<name>` links point at packages in a
    /// checkout's `.claude/skills`, with every kind of link the reader refuses.
    #[cfg(unix)]
    fn linked_home() -> (TempDir, TempDir, TempDir) {
        use std::os::unix::fs::symlink;
        let home = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let h = home.path();
        let packages = h.join("work/ai/.claude/skills");
        for name in ["demo-review", "abs-review", "via-review", "file-link"] {
            write_skill(
                &packages,
                name,
                &format!("---\nname: {name}\n---\n# {name}\n本文"),
            );
        }
        write_skill(&packages, "demo-review/nested", "# nested");
        fs::write(packages.join("plain"), "not a folder").unwrap();
        write_skill(&h.join("notes-place"), "notes", "# notes");
        write_skill(&h.join("work"), "skills/odd", "# odd");
        write_skill(outside.path(), ".claude/skills/far", "# far");
        write_skill(outside.path(), "secret", "# secret");
        fs::remove_file(packages.join("file-link/SKILL.md")).unwrap();
        symlink(
            outside.path().join("secret/SKILL.md"),
            packages.join("file-link/SKILL.md"),
        )
        .unwrap();
        symlink(h.join("work/ai"), h.join("work/linked-ai")).unwrap();
        write_skill(h, ".agents/skills/real-one", "# real-one");
        let agents = h.join(".agents/skills");
        let links: [(&str, PathBuf); 10] = [
            (
                "demo-review",
                "../../work/ai/.claude/skills/demo-review".into(),
            ),
            ("abs-review", packages.join("abs-review")),
            ("alias", "../../work/ai/.claude/skills/demo-review".into()),
            ("far", outside.path().join(".claude/skills/far")),
            ("notes", h.join("notes-place/notes")),
            ("odd", h.join("work/skills/odd")),
            (
                "via-review",
                h.join("work/linked-ai/.claude/skills/via-review"),
            ),
            ("file-link", packages.join("file-link")),
            ("plain", packages.join("plain")),
            ("gone", packages.join("gone")),
        ];
        for (name, target) in links {
            symlink(target, agents.join(name)).unwrap();
        }
        // A link to a link: ~/.claude/skills/demo-review -> ~/.agents/skills/demo-review.
        fs::create_dir_all(h.join(".claude/skills")).unwrap();
        symlink(
            "../../.agents/skills/demo-review",
            h.join(".claude/skills/demo-review"),
        )
        .unwrap();
        // A workspace's link is never followed.
        fs::create_dir_all(workspace.path().join(".claude/skills")).unwrap();
        symlink(
            packages.join("demo-review"),
            workspace.path().join(".claude/skills/ws-link"),
        )
        .unwrap();
        (home, workspace, outside)
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_user_package_reads_and_no_other_link_does() {
        let (home, workspace, _outside) = linked_home();
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let ws = Some(workspace.path());
        let read = |id: &str| registry.document(ws, id);

        let linked = read("user:.agents/skills:demo-review").unwrap();
        assert_eq!(linked.body, "# demo-review\n本文");
        assert_eq!(
            linked.summary.source_path,
            ".agents/skills/demo-review/SKILL.md"
        );
        assert_eq!(
            linked.summary.abs_dir,
            home.path()
                .join(".agents/skills/demo-review")
                .to_string_lossy()
        );
        assert!(
            read("user:.agents/skills:abs-review").is_ok(),
            "an absolute link"
        );
        assert!(read("user:.agents/skills:real-one").is_ok());
        for id in [
            "user:.agents/skills:alias",
            "user:.agents/skills:far",
            "user:.agents/skills:notes",
            "user:.agents/skills:odd",
            "user:.agents/skills:via-review",
            "user:.agents/skills:file-link",
            "user:.agents/skills:plain",
            "user:.agents/skills:gone",
            "user:.agents/skills:demo-review/nested",
            "user:.agents/skills:../../work/ai/.claude/skills/demo-review",
            "user:.claude/skills:demo-review",
            "workspace:.claude/skills:ws-link",
        ] {
            assert!(
                matches!(read(id), Err(SkillError::SkillNotFound(_))),
                "{id}"
            );
        }

        // Viewing is a set of its own: listing and sending are unchanged.
        let listed: Vec<String> = registry
            .list(ws)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(listed, ["user:.agents/skills:real-one"]);
        assert!(matches!(
            registry.materialize(ws, &["user:.agents/skills:demo-review".to_owned()]),
            Err(SkillError::SkillNotFound(_))
        ));
        let readable: Vec<String> = registry
            .readable(ws)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(
            readable,
            [
                "user:.agents/skills:real-one",
                "user:.agents/skills:abs-review",
                "user:.agents/skills:demo-review",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_registration_folder_or_a_folder_on_its_way_that_is_a_link_is_not_read() {
        use std::os::unix::fs::symlink;
        let elsewhere = TempDir::new().unwrap();
        write_skill(elsewhere.path(), "skills/kept", "# kept");
        write_skill(elsewhere.path(), "dot/skills/kept", "# kept");
        // The workspace's .claude/skills itself, and a home whose .agents is a link.
        let workspace = TempDir::new().unwrap();
        fs::create_dir_all(workspace.path().join(".claude")).unwrap();
        symlink(
            elsewhere.path().join("skills"),
            workspace.path().join(".claude/skills"),
        )
        .unwrap();
        let home = TempDir::new().unwrap();
        symlink(elsewhere.path().join("dot"), home.path().join(".agents")).unwrap();
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let ws = Some(workspace.path());
        let listed: Vec<String> = registry
            .list(ws)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(
            listed,
            ["workspace:.claude/skills:kept", "user:.agents/skills:kept"],
            "listing follows these folders as before"
        );
        for id in &listed {
            assert!(
                matches!(registry.document(ws, id), Err(SkillError::SkillNotFound(_))),
                "{id}"
            );
        }
        assert!(registry.readable(ws).unwrap().is_empty());
        // A forbidden folder must not even be parsed to build the index.
        fs::write(elsewhere.path().join("skills/kept/SKILL.md"), [0xff]).unwrap();
        assert!(registry.readable(ws).unwrap().is_empty());
    }

    #[test]
    fn a_broken_package_does_not_hide_others_or_send_a_body_preview() {
        let home = TempDir::new().unwrap();
        write_skill(home.path(), ".agents/skills/ok", "# Valid\n\nBody text");
        write_skill(home.path(), ".agents/skills/bad", "placeholder");
        fs::write(home.path().join(".agents/skills/bad/SKILL.md"), [0xff]).unwrap();
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let index = registry.readable(None).unwrap();
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].id, "user:.agents/skills:ok");
        assert!(index[0].description.is_empty());
        assert!(registry
            .document(None, &index[0].id)
            .unwrap()
            .body
            .contains("Body text"));
    }

    #[test]
    fn a_skill_directly_in_its_registration_folder_reads_by_its_listed_id() {
        let home = TempDir::new().unwrap();
        write_skill(home.path(), ".agents/skills", "# Flat\nAt the root.");
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let listed = registry.list(None).unwrap();
        let document = registry.document(None, &listed[0].id).unwrap();
        assert_eq!(document.body, "# Flat\nAt the root.");
    }

    #[test]
    fn long_documents_are_cut_on_a_character_boundary() {
        let home = TempDir::new().unwrap();
        let body = "あ".repeat(MAX_DOCUMENT_BYTES / 3 + 10);
        write_skill(
            home.path(),
            ".agents/skills/long",
            &format!("# Long\n{body}"),
        );
        let registry = SkillRegistry::with_home_dir(Some(home.path().to_path_buf()));
        let document = registry.document(None, "user:.agents/skills:long").unwrap();
        assert!(document.truncated);
        assert!(document.body.len() <= MAX_DOCUMENT_BYTES);
        assert!(document.body.ends_with('あ'));
    }

    #[test]
    fn rejects_missing_skill_ids() {
        let workspace = TempDir::new().unwrap();
        let registry = SkillRegistry::with_home_dir(None);
        let err = registry
            .materialize(Some(workspace.path()), &["missing".to_string()])
            .unwrap_err();
        assert!(matches!(err, SkillError::SkillNotFound(_)));
    }
    #[test]
    fn discovers_codex_skills_in_default_and_relocated_homes() {
        for (case, relative, content, name, description, base_dir) in [
            (
                "default",
                ".codex/skills/reviewer",
                "---\nname: codex-reviewer\ndescription: Review with Codex\n---\n# Body\nReview.",
                "codex-reviewer",
                "Review with Codex",
                ".codex/skills/reviewer",
            ),
            (
                "relocated",
                "skills/auditor",
                "# Auditor\nAudit the change.",
                "Auditor",
                "Audit the change.",
                "skills/auditor",
            ),
        ] {
            let home = TempDir::new().unwrap();
            write_skill(home.path(), relative, content);
            let registry = if case == "default" {
                SkillRegistry::with_home_dir(Some(home.path().to_path_buf()))
            } else {
                SkillRegistry {
                    home_dir: None,
                    codex_home: Some(home.path().to_path_buf()),
                }
            };
            let skills = registry.list(None).unwrap();
            assert_eq!(skills.len(), 1, "{case}");
            let skill = &skills[0];
            assert_eq!(skill.source, SkillSource::UserCodex, "{case}");
            assert!(
                skill.id.contains("user:.codex/skills"),
                "{case}: {}",
                skill.id
            );
            assert_eq!(skill.name, name, "{case}");
            assert_eq!(skill.description, description, "{case}");
            assert!(skill.base_dir.ends_with(base_dir), "{case}");
            if case == "default" {
                assert_eq!(skill.base_dir, base_dir, "{case}");
            }
        }
    }
}
