//! Project lookup by filesystem path without a filesystem query per render.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use backend_protocol::{Project, ProjectId};

/// Finds the backend project rooted at a path. Paths are compared resolved so
/// that a symlinked or `/private`-less spelling still finds its project.
/// Resolving is a filesystem query and navigation history asks on every
/// render. Feed application prepares roots and known workspace spellings;
/// queries, including cold misses, never consult the filesystem.
/// The host's canonical spelling of a local path (symlinks resolved).
pub type CanonicalPath = fn(&Path) -> PathBuf;

#[derive(Default)]
pub(in crate::shell) struct ProjectPaths {
    index: RefCell<Index>,
    /// `None` keeps every path as spelled (a host without local paths).
    canonical: Option<CanonicalPath>,
}

#[derive(Default)]
struct Index {
    projects: Vec<(ProjectId, String)>,
    roots: HashMap<String, ProjectId>,
    spellings: HashMap<PathBuf, String>,
}

impl ProjectPaths {
    pub(in crate::shell) fn new(canonical: Option<CanonicalPath>) -> Self {
        Self {
            index: RefCell::default(),
            canonical,
        }
    }

    pub(in crate::shell) fn prepare<'a>(
        &self,
        projects: &[Project],
        paths: impl IntoIterator<Item = &'a Path>,
    ) {
        let mut index = self.index.borrow_mut();
        index.follow(projects, self.canonical);
        for path in paths {
            index
                .spellings
                .entry(path.to_path_buf())
                .or_insert_with(|| resolve(path, self.canonical));
        }
    }
    pub(in crate::shell) fn project_id(&self, path: &Path) -> Option<ProjectId> {
        let index = self.index.borrow();
        let spelling = path.to_string_lossy();
        let root = index
            .spellings
            .get(path)
            .map(String::as_str)
            .unwrap_or(&spelling);
        index.roots.get(root).copied()
    }

    pub(in crate::shell) fn resolved_path(&self, path: &Path) -> String {
        self.index
            .borrow()
            .spellings
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    }
}

impl Index {
    /// Feeds repeat an unchanged project list many times a second; only a
    /// changed list is resolved again, and it drops the old resolutions.
    fn follow(&mut self, projects: &[Project], canonical: Option<CanonicalPath>) {
        let unchanged = self.projects.len() == projects.len()
            && self
                .projects
                .iter()
                .zip(projects)
                .all(|((id, root), project)| *id == project.id && *root == project.git_repo_path);
        if unchanged {
            return;
        }
        self.projects = projects
            .iter()
            .map(|project| (project.id, project.git_repo_path.clone()))
            .collect();
        self.roots.clear();
        self.spellings.clear();
        for project in projects {
            let path = Path::new(&project.git_repo_path);
            let resolved = resolve(path, canonical);
            self.roots.insert(resolved.clone(), project.id);
            self.spellings.insert(path.to_path_buf(), resolved);
        }
    }
}

fn resolve(path: &Path, canonical: Option<CanonicalPath>) -> String {
    #[cfg(test)]
    RESOLUTIONS.with(|count| count.set(count.get() + 1));
    canonical
        .map_or_else(|| path.to_path_buf(), |canonical| canonical(path))
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
thread_local! { static RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn canonicalize(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    #[test]
    fn a_host_without_local_paths_compares_spellings_as_given() {
        let paths = ProjectPaths::default();
        let projects = vec![project(1, Path::new("/work/repo"))];
        paths.prepare(&projects, [Path::new("/work/alias")]);
        assert_eq!(
            paths.project_id(Path::new("/work/repo")),
            Some(projects[0].id)
        );
        assert_eq!(paths.project_id(Path::new("/work/alias")), None);
    }

    #[test]
    fn render_queries_including_unknown_paths_do_not_touch_the_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project(1, dir.path())];
        let paths = ProjectPaths::new(Some(canonicalize));
        paths.prepare(&projects, [dir.path()]);
        RESOLUTIONS.with(|count| count.set(0));
        assert_eq!(paths.project_id(dir.path()), Some(projects[0].id));
        assert_eq!(paths.project_id(&dir.path().join("unknown")), None);
        assert_eq!(RESOLUTIONS.with(std::cell::Cell::get), 0);
    }

    fn project(number: u128, root: &Path) -> Project {
        let now = chrono::Utc::now();
        Project {
            id: ProjectId::from_uuid(uuid::Uuid::from_u128(number)),
            slug: None,
            name: format!("project {number}"),
            git_repo_path: root.to_string_lossy().into_owned(),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: now,
            updated_at: now,
            is_general: false,
            is_current_general: false,
        }
    }

    // Symlinks need elevated privileges on Windows.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_spelling_of_a_root_finds_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let paths = ProjectPaths::new(Some(canonicalize));
        let projects = vec![project(1, &root)];
        paths.prepare(&projects, [alias.as_path()]);

        assert_eq!(paths.project_id(&alias), Some(projects[0].id));
        assert_eq!(paths.project_id(&dir.path().join("elsewhere")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_resolved_spelling_is_answered_without_the_filesystem() {
        // Navigation history is checked on every render; resolving its keys
        // must not cost a filesystem query per frame.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let paths = ProjectPaths::new(Some(canonicalize));
        let projects = vec![project(1, &root)];
        paths.prepare(&projects, [alias.as_path()]);
        assert_eq!(paths.project_id(&alias), Some(projects[0].id));

        std::fs::remove_file(&alias).unwrap();
        assert_eq!(paths.project_id(&alias), Some(projects[0].id));
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_project_list_drops_resolutions_made_for_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let paths = ProjectPaths::new(Some(canonicalize));
        let projects = vec![project(1, &first), project(2, &second)];
        paths.prepare(&projects, [alias.as_path()]);
        assert_eq!(
            paths.project_id(&alias),
            Some(ProjectId::from_uuid(uuid::Uuid::from_u128(1)))
        );

        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&second, &alias).unwrap();
        let projects = vec![project(2, &second)];
        paths.prepare(&projects, [alias.as_path()]);
        assert_eq!(
            paths.project_id(&alias),
            Some(ProjectId::from_uuid(uuid::Uuid::from_u128(2)))
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unchanged_project_list_keeps_its_resolutions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let paths = ProjectPaths::new(Some(canonicalize));
        let projects = vec![project(1, &root)];
        paths.prepare(&projects, [alias.as_path()]);
        assert_eq!(paths.project_id(&alias), Some(projects[0].id));

        // Feeds arrive many times a second with the same projects.
        std::fs::remove_file(&alias).unwrap();
        let projects = projects.clone();
        paths.prepare(&projects, [alias.as_path()]);
        assert_eq!(paths.project_id(&alias), Some(projects[0].id));
    }
}
