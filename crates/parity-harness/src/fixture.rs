//! The checked-in parity fixture spec and the parts of materializing it
//! that do not involve the server: the spec revision and the fixture
//! repository.
//!
//! The repository is checked in as plain files under `<spec>/repo/` (a
//! nested `.git` would be recorded as a gitlink) and turned into a git
//! repository at materialization, with a fixed identity and the fixture
//! clock as author and committer date, so its commit id is the same on
//! every host.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{hex_digest, load_json};

/// The fixture description inside a spec directory.
pub const FIXTURE_FILE: &str = "fixture.json";
/// The repository tree inside a spec directory.
pub const REPOSITORY_DIR: &str = "repo";
/// Written into a materialized profile.
pub const REVISION_FILE: &str = "fixture-revision";

const COMMITTER_NAME: &str = "Chro Parity Fixture";
const COMMITTER_EMAIL: &str = "fixture@parity.invalid";

/// The fields of `fixture.json` read when materializing the repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FixtureClock {
    /// `YYYY-MM-DDTHH:MM:SSZ`; the frozen time of every capture.
    pub clock: String,
}

/// SHA-256 over every file of the spec directory: for each file in
/// byte order of its `/`-separated relative path, the path, a NUL, the
/// length as a decimal, a NUL and the bytes. Symlinks and other
/// non-regular files are rejected so the revision never depends on what
/// a link points at.
pub fn fixture_revision(spec: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_files(spec, Path::new(""), &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    for relative in &files {
        let bytes = std::fs::read(spec.join(relative))
            .with_context(|| format!("read {}", spec.join(relative).display()))?;
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        hasher.update(bytes.len().to_string().as_bytes());
        hasher.update([0]);
        hasher.update(&bytes);
    }
    Ok(hex_digest(&hasher.finalize()))
}

/// Relative `/`-separated paths of the regular files under `root/relative`.
fn collect_files(root: &Path, relative: &Path, files: &mut Vec<String>) -> Result<()> {
    let directory = root.join(relative);
    let entries =
        std::fs::read_dir(&directory).with_context(|| format!("read {}", directory.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("read {}", directory.display()))?;
        let child = relative.join(entry.file_name());
        let file_type = entry
            .file_type()
            .with_context(|| format!("stat {}", entry.path().display()))?;
        if file_type.is_dir() {
            collect_files(root, &child, files)?;
        } else if file_type.is_file() {
            let Some(path) = child.to_str() else {
                bail!("fixture path {} is not UTF-8", child.display());
            };
            files.push(path.replace(std::path::MAIN_SEPARATOR, "/"));
        } else {
            bail!(
                "fixture entry {} is not a regular file or directory",
                entry.path().display()
            );
        }
    }
    Ok(())
}

pub fn materialize_repository(spec: &Path, destination: &Path) -> Result<String> {
    let FixtureClock { clock } = load_json(&spec.join(FIXTURE_FILE))?;
    let date = git_date(&clock)?;
    if destination.exists() {
        bail!(
            "repository destination {} already exists",
            destination.display()
        );
    }
    let source = spec.join(REPOSITORY_DIR);
    let mut files = Vec::new();
    collect_files(&source, Path::new(""), &mut files)?;
    for relative in &files {
        let target = destination.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        std::fs::copy(source.join(relative), &target)
            .with_context(|| format!("copy {relative} into {}", destination.display()))?;
    }

    let templates = tempfile::tempdir().context("create an empty git template directory")?;
    let template = format!("--template={}", templates.path().display());
    run_git(
        destination,
        &date,
        &["init", "--quiet", "--initial-branch=main", &template],
    )?;
    run_git(destination, &date, &["add", "--all"])?;
    run_git(
        destination,
        &date,
        &[
            "commit",
            "--quiet",
            "--no-verify",
            "--message",
            "Fixture repository",
        ],
    )?;
    run_git(destination, &date, &["rev-parse", "HEAD"])
}

/// `YYYY-MM-DDTHH:MM:SSZ` as a date git parses the same way everywhere.
fn git_date(clock: &str) -> Result<String> {
    parse_clock(clock)?;
    Ok(format!("{} {} +0000", &clock[..10], &clock[11..19]))
}

/// Run git in `repository` with no user, system or inherited git
/// configuration, so hooks, signing and identity settings of the host
/// cannot change the result.
fn run_git(repository: &Path, date: &str, args: &[&str]) -> Result<String> {
    let mut command = process::std_command("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .arg("-C")
        .arg(repository)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device())
        .env("GIT_AUTHOR_NAME", COMMITTER_NAME)
        .env("GIT_AUTHOR_EMAIL", COMMITTER_EMAIL)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_NAME", COMMITTER_NAME)
        .env("GIT_COMMITTER_EMAIL", COMMITTER_EMAIL)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .with_context(|| format!("run git {args:?}"))?;
    if !output.status.success() {
        bail!(
            "git {args:?} failed in {}: {}",
            repository.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The parts of `fixture.json` that shape the profile on disk: the session
/// worktrees, and the ids capture steps refer to. The server reads the whole
/// document when it imports it.
#[derive(Debug, Clone, Deserialize)]
pub struct FixtureLayout {
    pub clock: String,
    #[serde(default)]
    pub projects: Vec<LayoutProject>,
    #[serde(default)]
    pub tasks: Vec<LayoutTask>,
    #[serde(default)]
    pub runs: Vec<LayoutRun>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayoutProject {
    pub id: String,
    #[serde(default)]
    pub slug: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayoutTask {
    pub id: String,
    pub project_id: String,
    pub branch: Option<String>,
    /// Relative to the profile; holds a checkout of `branch` plus the files
    /// under the same relative path in the spec, left uncommitted.
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayoutRun {
    pub id: String,
}

/// A profile directory with the fixture's files in place, ready for the
/// server import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedProfile {
    pub commit: String,
    pub revision: String,
}

/// Create `profile` with the fixture repository at `repo` and every session
/// worktree the fixture names.
pub fn prepare_profile(spec: &Path, profile: &Path) -> Result<PreparedProfile> {
    let layout: FixtureLayout = load_json(&spec.join(FIXTURE_FILE))?;
    let date = git_date(&layout.clock)?;
    let mut worktrees = Vec::new();
    for task in &layout.tasks {
        let Some(worktree) = &task.worktree else {
            continue;
        };
        let inside = !worktree.is_empty()
            && Path::new(worktree)
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)));
        if !inside {
            bail!(
                "task {} has worktree {worktree:?}, which is not inside the profile",
                task.id
            );
        }
        let Some(branch) = &task.branch else {
            bail!("task {} has a worktree but no branch", task.id);
        };
        worktrees.push((worktree, branch));
    }

    if let Some(parent) = profile.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    std::fs::create_dir(profile)
        .with_context(|| format!("create profile {} (it must not exist)", profile.display()))?;
    let repository = profile.join(REPOSITORY_DIR);
    let commit = materialize_repository(spec, &repository)?;
    for (worktree, branch) in worktrees {
        let target = profile.join(worktree);
        let Some(target_arg) = target.to_str() else {
            bail!("worktree path {} is not UTF-8", target.display());
        };
        run_git(
            &repository,
            &date,
            &[
                "worktree", "add", "--quiet", "-b", branch, target_arg, "main",
            ],
        )?;
        let overlay = spec.join(worktree);
        if overlay.is_dir() {
            let mut files = Vec::new();
            collect_files(&overlay, Path::new(""), &mut files)?;
            for relative in files {
                let destination = target.join(&relative);
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("create {}", parent.display()))?;
                }
                std::fs::copy(overlay.join(&relative), &destination)
                    .with_context(|| format!("copy {relative} into {}", target.display()))?;
            }
        }
    }
    Ok(PreparedProfile {
        commit,
        revision: fixture_revision(spec)?,
    })
}

/// Every route and approval in the capture spec names a project, session
/// and run the fixture holds.
pub fn check_capture_references(
    captures: &crate::capture_spec::CaptureSpecFile,
    layout: &FixtureLayout,
) -> Result<()> {
    use crate::capture_spec::Step;
    use std::collections::{BTreeMap, BTreeSet};

    let projects: BTreeSet<&str> = layout.projects.iter().map(|p| p.id.as_str()).collect();
    let tasks: BTreeMap<&str, &str> = layout
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task.project_id.as_str()))
        .collect();
    let runs: BTreeSet<&str> = layout.runs.iter().map(|run| run.id.as_str()).collect();
    let mut problems = Vec::new();
    for scene in &captures.scenes {
        let routes =
            std::iter::once(scene.route.as_str()).chain(scene.steps.iter().filter_map(|step| {
                match step {
                    Step::Route { route } => Some(route.as_str()),
                    _ => None,
                }
            }));
        for route in routes {
            let Some(query) = route.strip_prefix("/session?") else {
                continue;
            };
            let value = |name: &str| {
                query
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value)
            };
            let (Some(project), Some(task)) = (value("project"), value("task")) else {
                problems.push(format!(
                    "{} opens {route}, which names no project and task",
                    scene.id
                ));
                continue;
            };
            if !projects.contains(project) {
                problems.push(format!(
                    "{} opens project {project}, which the fixture does not hold",
                    scene.id
                ));
            }
            match tasks.get(task) {
                None => problems.push(format!(
                    "{} opens task {task}, which the fixture does not hold",
                    scene.id
                )),
                Some(owner) if *owner != project => problems.push(format!(
                    "{}: task {task} is not in project {project}",
                    scene.id
                )),
                Some(_) => {}
            }
        }
        for step in &scene.steps {
            if let Step::CreateApproval { task_run_id, .. } = step {
                if !runs.contains(task_run_id.as_str()) {
                    problems.push(format!(
                        "{} asks for an approval on run {task_run_id}, which the fixture does not hold",
                        scene.id
                    ));
                }
            }
        }
    }
    if !problems.is_empty() {
        bail!("capture spec and fixture disagree: {}", problems.join("; "));
    }
    Ok(())
}

/// Milliseconds since the Unix epoch of a `YYYY-MM-DDTHH:MM:SSZ` clock.
pub fn clock_unix_millis(clock: &str) -> Result<i64> {
    let [year, month, day, hour, minute, second] = parse_clock(clock)?;
    // Days since 1970-01-01 in the proleptic Gregorian calendar.
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = shifted_year.div_euclid(400);
    let year_of_era = shifted_year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Ok(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1_000)
}

/// Year, month, day, hour, minute and second of a `YYYY-MM-DDTHH:MM:SSZ`
/// clock, each checked against the calendar.
fn parse_clock(clock: &str) -> Result<[i64; 6]> {
    let bytes = clock.as_bytes();
    let well_formed = bytes.len() == 20
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        });
    if !well_formed {
        bail!("fixture clock {clock:?} is not YYYY-MM-DDTHH:MM:SSZ");
    }
    let field = |range: std::ops::Range<usize>| -> i64 {
        clock[range].parse().expect("digits checked above")
    };
    let [year, month, day, hour, minute, second] = [
        field(0..4),
        field(5..7),
        field(8..10),
        field(11..13),
        field(14..16),
        field(17..19),
    ];
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        bail!("fixture clock {clock:?} is not a calendar time");
    }
    Ok([year, month, day, hour, minute, second])
}

fn null_device() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "NUL" } else { "/dev/null" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn spec() -> tempfile::TempDir {
        let spec = tempfile::tempdir().unwrap();
        write(
            spec.path(),
            FIXTURE_FILE,
            r#"{ "clock": "2026-12-04T09:00:00Z" }"#,
        );
        write(spec.path(), "repo/README.md", "# Fixture\n");
        write(spec.path(), "repo/src/main.rs", "fn main() {}\n");
        spec
    }

    fn git(repository: &Path, args: &[&str]) -> String {
        let output = process::std_command("git")
            .arg("-C")
            .arg(repository)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn the_revision_is_stable_and_covers_paths_and_contents() {
        let first = spec();
        let second = spec();
        let revision = fixture_revision(first.path()).unwrap();
        assert_eq!(revision.len(), 64);
        assert_eq!(revision, fixture_revision(second.path()).unwrap());

        write(second.path(), "repo/src/main.rs", "fn main() { }\n");
        assert_ne!(revision, fixture_revision(second.path()).unwrap());

        let renamed = spec();
        std::fs::rename(
            renamed.path().join("repo/README.md"),
            renamed.path().join("repo/README.txt"),
        )
        .unwrap();
        assert_ne!(revision, fixture_revision(renamed.path()).unwrap());
    }

    #[test]
    fn the_revision_does_not_depend_on_file_times() {
        let spec = spec();
        let before = fixture_revision(spec.path()).unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(spec.path().join("repo/README.md"))
            .unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        assert_eq!(before, fixture_revision(spec.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn the_revision_rejects_symlinks() {
        let spec = spec();
        std::os::unix::fs::symlink("README.md", spec.path().join("repo/link.md")).unwrap();
        let error = fixture_revision(spec.path()).unwrap_err();
        assert!(format!("{error:#}").contains("link.md"));
    }

    #[test]
    fn materializing_twice_yields_the_same_commit() {
        let spec = spec();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_commit = materialize_repository(spec.path(), &first.path().join("repo")).unwrap();
        let second_commit =
            materialize_repository(spec.path(), &second.path().join("repo")).unwrap();
        assert_eq!(first_commit.len(), 40);
        assert_eq!(first_commit, second_commit);

        let repository = first.path().join("repo");
        assert_eq!(git(&repository, &["rev-parse", "HEAD"]), first_commit);
        assert_eq!(git(&repository, &["branch", "--show-current"]), "main");
        assert_eq!(git(&repository, &["status", "--porcelain"]), "");
        // Epoch seconds and an explicit zone format: git versions differ in
        // how %aI spells UTC (Z or +00:00).
        assert_eq!(
            git(
                &repository,
                &[
                    "log",
                    "-1",
                    "--date=format:%z",
                    "--format=%an <%ae> %at %ct %ad"
                ]
            ),
            format!("{COMMITTER_NAME} <{COMMITTER_EMAIL}> 1796374800 1796374800 +0000")
        );
        assert_eq!(git(&repository, &["ls-files"]), "README.md\nsrc/main.rs");
    }

    #[test]
    fn materializing_refuses_an_existing_destination_and_a_bad_clock() {
        let spec = spec();
        let existing = tempfile::tempdir().unwrap();
        assert!(materialize_repository(spec.path(), existing.path()).is_err());

        write(
            spec.path(),
            FIXTURE_FILE,
            r#"{ "clock": "2026-12-04 09:00" }"#,
        );
        let destination = tempfile::tempdir().unwrap();
        let error =
            materialize_repository(spec.path(), &destination.path().join("repo")).unwrap_err();
        assert!(format!("{error:#}").contains("YYYY-MM-DDTHH:MM:SSZ"));
    }

    fn checked_in_spec() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/20261204-web-parity")
    }

    #[test]
    fn the_checked_in_spec_prepares_a_profile_its_document_agrees_with() {
        let spec = checked_in_spec();
        let destination = tempfile::tempdir().unwrap();
        let profile = destination.path().join("profile");
        let prepared = prepare_profile(&spec, &profile).unwrap();
        assert_eq!(prepared.revision, fixture_revision(&spec).unwrap());

        // Runs record the commit their worktree started from.
        let document: serde_json::Value = load_json(&spec.join(FIXTURE_FILE)).unwrap();
        for run in document["runs"].as_array().unwrap() {
            assert_eq!(run["before_head_commit"], prepared.commit.as_str());
        }
        let worktree = profile.join("worktrees/blank-guest");
        assert_eq!(
            git(&worktree, &["branch", "--show-current"]),
            "fixture/blank-guest"
        );
        assert_eq!(
            git(&worktree, &["status", "--porcelain"]),
            "M src/format.ts"
        );
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), prepared.commit);

        let captures = crate::capture_spec::CaptureSpecFile::load(&spec).unwrap();
        let layout: FixtureLayout = load_json(&spec.join(FIXTURE_FILE)).unwrap();
        check_capture_references(&captures, &layout).unwrap();
    }

    #[test]
    fn preparing_twice_gives_the_same_files() {
        let spec = spec();
        write(
            spec.path(),
            FIXTURE_FILE,
            r#"{ "clock": "2026-12-04T09:00:00Z", "tasks": [
                { "id": "t", "project_id": "p", "branch": "fixture/edit", "worktree": "worktrees/edit" }
            ] }"#,
        );
        write(
            spec.path(),
            "worktrees/edit/src/main.rs",
            "fn main() { edit() }\n",
        );
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        // Missing parent directories are created; the profile itself must be new.
        let one = prepare_profile(spec.path(), &first.path().join("runs/a/profile")).unwrap();
        let two = prepare_profile(spec.path(), &second.path().join("runs/a/profile")).unwrap();
        assert_eq!(one, two);
        for profile in [first.path(), second.path()] {
            let worktree = profile.join("runs/a/profile/worktrees/edit");
            assert_eq!(
                std::fs::read_to_string(worktree.join("src/main.rs")).unwrap(),
                "fn main() { edit() }\n"
            );
            assert_eq!(git(&worktree, &["status", "--porcelain"]), "M src/main.rs");
        }
    }

    #[test]
    fn preparing_refuses_worktrees_outside_the_profile_and_an_existing_profile() {
        let spec = spec();
        write(
            spec.path(),
            FIXTURE_FILE,
            r#"{ "clock": "2026-12-04T09:00:00Z", "tasks": [
                { "id": "t", "project_id": "p", "branch": "b", "worktree": "../escape" }
            ] }"#,
        );
        let destination = tempfile::tempdir().unwrap();
        let error = prepare_profile(spec.path(), &destination.path().join("profile")).unwrap_err();
        assert!(format!("{error:#}").contains("../escape"), "{error:#}");

        let existing = tempfile::tempdir().unwrap();
        assert!(prepare_profile(spec.path(), existing.path()).is_err());
    }

    #[test]
    fn capture_references_must_exist_in_the_fixture() {
        use crate::capture_spec::{tests::spec as capture_spec, tests::template, Step};
        let layout: FixtureLayout = serde_json::from_str(
            r#"{ "clock": "2026-12-04T09:00:00Z",
                 "projects": [{ "id": "p", "name": "P" }],
                 "tasks": [{ "id": "t", "project_id": "p" }, { "id": "other", "project_id": "q" }],
                 "runs": [{ "id": "r" }] }"#,
        )
        .unwrap();
        let mut known = template("known");
        known.route = "/session?project=p&task=t".to_string();
        known.steps = vec![Step::CreateApproval {
            task_run_id: "r".to_string(),
            tool_name: "Bash".to_string(),
            tool_input: serde_json::json!({}),
        }];
        check_capture_references(&capture_spec(vec![known.clone()]), &layout).unwrap();

        let mut unknown = known.clone();
        unknown.route = "/session?project=p&task=missing".to_string();
        unknown.steps.push(Step::Route {
            route: "/session?project=p&task=other".to_string(),
        });
        unknown.steps.push(Step::CreateApproval {
            task_run_id: "gone".to_string(),
            tool_name: "Bash".to_string(),
            tool_input: serde_json::json!({}),
        });
        let error = format!(
            "{:#}",
            check_capture_references(&capture_spec(vec![unknown]), &layout).unwrap_err()
        );
        assert!(error.contains("task missing"), "{error}");
        assert!(error.contains("task other is not in project p"), "{error}");
        assert!(error.contains("run gone"), "{error}");
    }

    #[test]
    fn the_clock_converts_to_unix_milliseconds() {
        assert_eq!(clock_unix_millis("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(
            clock_unix_millis("2000-02-29T23:59:59Z").unwrap(),
            951_868_799_000
        );
        assert_eq!(
            clock_unix_millis("2026-12-04T09:00:00Z").unwrap(),
            1_796_374_800_000
        );
        assert!(clock_unix_millis("2026-02-30T00:00:00Z").is_err());
        assert!(clock_unix_millis("2026-12-04 09:00:00").is_err());
    }
}
