//! Which paths belong to a worktree as the tree, editors, search index and
//! watchers see it.
//!
//! One policy for every consumer: everything except hard-ignored trees and
//! paths excluded by the workspace's own `.gitignore` files (at any depth,
//! deeper rules winning) and `.git/info/exclude`. User-global ignore files
//! and `.ignore` files are deliberately not consulted: they must not hide
//! source files from the tree, open editors, or the search index.
//!
//! Rules are compiled lazily per directory and cached. A change to a rule
//! file (or to a directory that may hold one) is reported through
//! [`IgnorePolicy::note_change`], which drops the stale rules and names the
//! directory whose visible contents may have changed.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    ops::{Bound, ControlFlow},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// Directories whose contents are never part of a worktree. `.git` is git's
/// own metadata (never in `.gitignore`); the others are the usual heavy
/// dependency and build trees and are dropped even when a repository forgets
/// to ignore them.
pub const HARD_IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// The repository-local exclude file, relative to the worktree root.
pub const INFO_EXCLUDE: &str = ".git/info/exclude";

const RULE_FILE: &str = ".gitignore";

/// Whether a single path component names a hard-ignored tree.
pub fn is_hard_ignored_name(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| HARD_IGNORED_DIRS.contains(&name))
}

/// Whether `relative` (relative to the worktree root) is a file that holds
/// ignore rules.
pub fn is_rule_file(relative: &Path) -> bool {
    relative == Path::new(INFO_EXCLUDE) || relative.file_name() == Some(OsStr::new(RULE_FILE))
}

/// One entry reached by [`IgnorePolicy::walk`].
pub struct WalkEntry<'a> {
    pub path: &'a Path,
    /// Not followed through symlinks.
    pub metadata: &'a Metadata,
    /// Excluded by the workspace rules. Ignored directories are reported but
    /// never descended into; hard-ignored trees are not reported at all.
    pub ignored: bool,
}

/// The ignore policy of one worktree root.
pub struct IgnorePolicy {
    root: PathBuf,
    /// Compiled rules per directory, empty where a directory has none.
    rules: BTreeMap<PathBuf, Arc<Gitignore>>,
}

impl IgnorePolicy {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            rules: BTreeMap::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `path` (absolute, under the root) is outside the worktree. A
    /// path outside the root is ignored; the root itself is not.
    pub fn is_ignored(&mut self, path: &Path, is_dir: bool) -> bool {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return true;
        };
        let mut chain = vec![self.rules_in(&self.root.clone())];
        let mut current = self.root.clone();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return true;
            };
            if is_hard_ignored_name(name) {
                return true;
            }
            current.push(name);
            // Ancestors of a path are directories.
            let is_last = components.peek().is_none();
            if chain_ignores(&chain, &current, !is_last || is_dir) {
                return true;
            }
            if !is_last {
                chain.push(self.rules_in(&current));
            }
        }
        false
    }

    /// Visit `scope` (absolute, under the root) and everything below it that
    /// the policy reaches, in no particular order. The root itself is never
    /// reported. A missing or unreadable scope or entry is skipped, not an
    /// error: one protected directory must not fail the whole walk. Only an
    /// unexpected I/O failure is returned.
    pub fn walk(
        &mut self,
        scope: &Path,
        mut visit: impl FnMut(WalkEntry<'_>) -> ControlFlow<()>,
    ) -> io::Result<()> {
        let Ok(relative) = scope.strip_prefix(&self.root) else {
            return Ok(());
        };
        let mut chain = vec![self.rules_in(&self.root.clone())];
        let mut path = self.root.clone();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Ok(());
            };
            if is_hard_ignored_name(name) {
                return Ok(());
            }
            path.push(name);
            if components.peek().is_none() {
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if is_absent(&error) => return Ok(()),
                    Err(error) => return Err(error),
                };
                let ignored = chain_ignores(&chain, &path, metadata.is_dir());
                if visit(WalkEntry {
                    path: &path,
                    metadata: &metadata,
                    ignored,
                })
                .is_break()
                    || ignored
                    || !metadata.is_dir()
                {
                    return Ok(());
                }
            } else if chain_ignores(&chain, &path, true) {
                return Ok(());
            }
            chain.push(self.rules_in(&path));
        }
        self.walk_dir(&path, &mut chain, &mut visit).map(|_| ())
    }

    fn walk_dir(
        &mut self,
        dir: &Path,
        chain: &mut Vec<Arc<Gitignore>>,
        visit: &mut impl FnMut(WalkEntry<'_>) -> ControlFlow<()>,
    ) -> io::Result<ControlFlow<()>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if is_absent(&error) => return Ok(ControlFlow::Continue(())),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if is_absent(&error) => continue,
                Err(error) => return Err(error),
            };
            if is_hard_ignored_name(&entry.file_name()) {
                continue;
            }
            // Does not follow symlinks.
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if is_absent(&error) => continue,
                Err(error) => return Err(error),
            };
            let path = entry.path();
            let ignored = chain_ignores(chain, &path, metadata.is_dir());
            let flow = visit(WalkEntry {
                path: &path,
                metadata: &metadata,
                ignored,
            });
            if flow.is_break() {
                return Ok(flow);
            }
            if metadata.is_dir() && !ignored {
                chain.push(self.rules_in(&path));
                let walked = self.walk_dir(&path, chain, visit);
                chain.pop();
                if walked?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Record a change at `path` (absolute). Drops every cached rule the
    /// change can invalidate: a replaced directory may bring different rule
    /// files. Returns the directory whose visible contents changed because
    /// its rules changed, or `None` when `path` holds no rules.
    pub fn note_change(&mut self, path: &Path) -> Option<PathBuf> {
        let stale: Vec<PathBuf> = self
            .rules
            .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
            .take_while(|(dir, _)| dir.starts_with(path))
            .map(|(dir, _)| dir.clone())
            .collect();
        for dir in stale {
            self.rules.remove(&dir);
        }
        let relative = path.strip_prefix(&self.root).ok()?;
        if !is_rule_file(relative) {
            return None;
        }
        let owner = if relative == Path::new(INFO_EXCLUDE) {
            self.root.clone()
        } else {
            path.parent()?.to_path_buf()
        };
        self.rules.remove(&owner);
        Some(owner)
    }

    fn rules_in(&mut self, dir: &Path) -> Arc<Gitignore> {
        if let Some(rules) = self.rules.get(dir) {
            return rules.clone();
        }
        let mut builder = GitignoreBuilder::new(dir);
        let mut files = vec![dir.join(RULE_FILE)];
        if dir == self.root {
            files.push(dir.join(INFO_EXCLUDE));
        }
        for file in files {
            if file.is_file() {
                builder.add(file);
            }
        }
        let rules = Arc::new(builder.build().unwrap_or_else(|error| {
            tracing::warn!(dir = %dir.display(), "invalid ignore rules: {error}");
            Gitignore::empty()
        }));
        self.rules.insert(dir.to_path_buf(), rules.clone());
        rules
    }
}

/// Deeper rules take precedence, as in git. A walk never descends into an
/// ignored directory, so only the entry itself is matched.
fn chain_ignores(chain: &[Arc<Gitignore>], path: &Path, is_dir: bool) -> bool {
    for rules in chain.iter().rev() {
        let matched = rules.matched(path, is_dir);
        if matched.is_ignore() {
            return true;
        }
        if matched.is_whitelist() {
            return false;
        }
    }
    false
}

/// Entries that vanished or cannot be read are outside the worktree view.
fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tempfile::tempdir;

    fn write_tree(root: &Path, files: &[&str]) {
        for path in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "source").unwrap();
        }
    }

    /// Visible paths under `scope`, relative to `root`.
    fn visible(policy: &mut IgnorePolicy, scope: &Path) -> BTreeSet<String> {
        let root = policy.root().to_path_buf();
        let mut paths = BTreeSet::new();
        policy
            .walk(scope, |entry| {
                if !entry.ignored {
                    let relative = entry.path.strip_prefix(&root).unwrap();
                    paths.insert(relative.to_string_lossy().replace('\\', "/"));
                }
                ControlFlow::Continue(())
            })
            .unwrap();
        paths
    }

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn keeps_unignored_build_and_dist_and_obeys_only_workspace_rules() {
        let (_dir, root) = canonical_tempdir();
        write_tree(
            &root,
            &[
                "build/source.rs",
                "dist/source.js",
                "nested/build/source.rs",
                ".hidden/source",
                "node_modules/pkg/source",
                "target/debug/source",
                "ignored/source",
            ],
        );
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        fs::write(root.join(".ignore"), "dist/\n").unwrap();
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "excluded.txt\n").unwrap();
        fs::write(root.join("excluded.txt"), "ignored").unwrap();
        let mut policy = IgnorePolicy::new(&root);
        let paths = visible(&mut policy, &root);
        for path in [
            "build/source.rs",
            "dist/source.js",
            "nested/build/source.rs",
            ".hidden/source",
        ] {
            assert!(paths.contains(path), "missing {path}");
        }
        for path in [
            "node_modules/pkg/source",
            "target/debug/source",
            "ignored",
            "ignored/source",
            "excluded.txt",
            ".git",
        ] {
            assert!(!paths.contains(path), "unexpected {path}");
        }
        assert!(policy.is_ignored(&root.join("ignored/source"), false));
        assert!(policy.is_ignored(&root.join("node_modules/x"), false));
        assert!(!policy.is_ignored(&root.join("dist/source.js"), false));
    }

    #[test]
    fn rules_apply_at_every_depth_with_deeper_rules_winning() {
        let (_dir, root) = canonical_tempdir();
        write_tree(
            &root,
            &[
                "repo/src/main.py",
                "repo/venv/lib/site.py",
                "repo/logs/keep.log",
                "repo/logs/drop.log",
                "other/venv/lib/site.py",
            ],
        );
        fs::write(root.join("repo/.gitignore"), "/venv/\n*.log\n").unwrap();
        fs::write(root.join("repo/logs/.gitignore"), "!keep.log\n").unwrap();
        let mut policy = IgnorePolicy::new(&root);
        let paths = visible(&mut policy, &root);
        for path in [
            "repo/src/main.py",
            "repo/logs/keep.log",
            "other/venv/lib/site.py",
        ] {
            assert!(paths.contains(path), "missing {path}");
        }
        for path in ["repo/venv", "repo/venv/lib/site.py", "repo/logs/drop.log"] {
            assert!(!paths.contains(path), "unexpected {path}");
        }
        assert!(policy.is_ignored(&root.join("repo/venv/lib/site.py"), false));
        assert!(!policy.is_ignored(&root.join("repo/logs/keep.log"), false));
        assert!(policy.is_ignored(&root.join("repo/logs/drop.log"), false));
    }

    #[test]
    fn ignored_directories_are_reported_without_their_contents() {
        let (_dir, root) = canonical_tempdir();
        write_tree(&root, &["ignored/a", "ignored/b", "visible"]);
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        let mut reported = BTreeSet::new();
        IgnorePolicy::new(&root)
            .walk(&root, |entry| {
                let relative = entry.path.strip_prefix(&root).unwrap();
                reported.insert((relative.to_string_lossy().into_owned(), entry.ignored));
                ControlFlow::Continue(())
            })
            .unwrap();
        assert!(reported.contains(&("ignored".to_string(), true)));
        assert!(reported.contains(&("visible".to_string(), false)));
        assert!(!reported
            .iter()
            .any(|(path, _)| path.starts_with("ignored/")));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_does_not_fail_the_walk() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root) = canonical_tempdir();
        write_tree(&root, &["locked/secret", "open/file"]);
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let paths = visible(&mut IgnorePolicy::new(&root), &root);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(paths.contains("open/file"));
        assert!(paths.contains("locked"));
    }

    #[test]
    fn a_scoped_walk_reads_only_its_subtree_and_respects_ancestor_rules() {
        let (_dir, root) = canonical_tempdir();
        write_tree(&root, &["a/one", "a/two/three", "b/four", "repo/venv/x"]);
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        let mut policy = IgnorePolicy::new(&root);
        assert_eq!(
            visible(&mut policy, &root.join("a")),
            ["a", "a/one", "a/two", "a/two/three"]
                .map(String::from)
                .into()
        );
        assert!(visible(&mut policy, &root.join("repo/venv/x")).is_empty());
        assert!(visible(&mut policy, &root.join("node_modules/pkg")).is_empty());
        assert!(visible(&mut policy, &root.join("missing/file")).is_empty());
    }

    #[test]
    fn editing_a_rule_file_names_its_directory_and_applies_the_new_rules() {
        let (_dir, root) = canonical_tempdir();
        write_tree(&root, &["repo/venv/x", "repo/src/y"]);
        let mut policy = IgnorePolicy::new(&root);
        assert!(!policy.is_ignored(&root.join("repo/venv/x"), false));
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        assert_eq!(
            policy.note_change(&root.join("repo/.gitignore")),
            Some(root.join("repo"))
        );
        assert!(policy.is_ignored(&root.join("repo/venv/x"), false));
        assert!(!policy.is_ignored(&root.join("repo/src/y"), false));
        assert_eq!(
            policy.note_change(&root.join(INFO_EXCLUDE)),
            Some(root.clone())
        );
        assert_eq!(policy.note_change(&root.join("repo/src/y")), None);
    }

    #[test]
    fn a_replaced_directory_drops_the_rules_cached_below_it() {
        let (_dir, root) = canonical_tempdir();
        write_tree(&root, &["repo/venv/x"]);
        fs::write(root.join("repo/.gitignore"), "venv/\n").unwrap();
        let mut policy = IgnorePolicy::new(&root);
        assert!(policy.is_ignored(&root.join("repo/venv/x"), false));
        fs::remove_file(root.join("repo/.gitignore")).unwrap();
        assert_eq!(policy.note_change(&root.join("repo")), None);
        assert!(!policy.is_ignored(&root.join("repo/venv/x"), false));
    }

    #[test]
    fn rule_files_are_recognized_by_name() {
        assert!(is_rule_file(Path::new(".gitignore")));
        assert!(is_rule_file(Path::new("a/b/.gitignore")));
        assert!(is_rule_file(Path::new(INFO_EXCLUDE)));
        assert!(!is_rule_file(Path::new("a/.ignore")));
        assert!(!is_rule_file(Path::new("gitignore")));
    }
}
