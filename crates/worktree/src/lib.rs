use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

mod checkout;
mod clone;

use git::GitService;
use once_cell::sync::Lazy;
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type SharedLock = Arc<AsyncMutex<()>>;
static WORKTREE_LOCKS: Lazy<AsyncMutex<HashMap<PathBuf, SharedLock>>> =
    Lazy::new(|| AsyncMutex::new(HashMap::new()));

/// Default directory used to store Chro worktrees when none is specified.
pub fn default_base_dir() -> PathBuf {
    if let Ok(custom) = env::var("CHRO_WORKTREE_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }

    let mut root = if cfg!(target_os = "linux") {
        PathBuf::from("/var/tmp")
    } else {
        env::temp_dir()
    };

    let dir_name = if cfg!(debug_assertions) {
        "chro-dev"
    } else {
        "chro"
    };

    root.push(dir_name);
    root.push("worktrees");
    root
}

/// Human-friendly slug used for directory and branch names.
pub fn slugify_title(input: &str) -> String {
    let slug = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    let trimmed = slug.trim_matches('-');
    let collapsed = trimmed
        .split('-')
        .filter(|segment| !segment.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("-");

    if collapsed.is_empty() {
        "task".to_string()
    } else {
        collapsed.chars().take(32).collect()
    }
}

fn short_id(value: &str) -> String {
    let alnum: String = value.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let trimmed = alnum.trim_start_matches('0');
    let slice = trimmed.chars().take(4).collect::<String>();
    if slice.is_empty() {
        "0000".to_string()
    } else {
        slice
    }
}

/// Directory name used for storing a particular attempt's worktree.
pub fn worktree_dir_name(task_title: &str, attempt_id: &str) -> String {
    format!("{}-{}", short_id(attempt_id), slugify_title(task_title))
}

/// Generates a deterministic attempt branch name (e.g. `ch/1a2b-fix-bug`).
pub fn generate_attempt_branch_name(task_title: &str, attempt_id: &str) -> String {
    format!(
        "ch/{short}-{slug}",
        short = short_id(attempt_id),
        slug = slugify_title(task_title)
    )
}

/// Resolves a fully-qualified worktree path inside a base directory.
pub fn resolve_worktree_path(
    base_dir: impl AsRef<Path>,
    task_title: &str,
    attempt_id: &str,
) -> PathBuf {
    base_dir
        .as_ref()
        .join(worktree_dir_name(task_title, attempt_id))
}

/// Parameters for ensuring a worktree exists.
#[derive(Debug, Clone)]
pub struct EnsureOptions {
    pub branch_name: String,
    pub base_branch: Option<String>,
    pub worktree_path: Option<PathBuf>,
    pub create_branch: bool,
}

impl EnsureOptions {
    pub fn new(branch: impl Into<String>) -> Self {
        Self {
            branch_name: branch.into(),
            base_branch: None,
            worktree_path: None,
            create_branch: false,
        }
    }

    pub fn with_base_branch(mut self, branch: impl Into<String>) -> Self {
        self.base_branch = Some(branch.into());
        self
    }

    pub fn with_worktree_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.worktree_path = Some(path.into());
        self
    }

    pub fn create_branch(mut self) -> Self {
        self.create_branch = true;
        self
    }
}

#[derive(Debug)]
pub struct WorktreeHandle {
    pub path: PathBuf,
    pub branch: String,
    pub freshly_created: bool,
}

/// Manager responsible for creating, reusing, and cleaning Chro worktrees.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    git: GitService,
    base_dir: Arc<PathBuf>,
}

impl Default for WorktreeManager {
    fn default() -> Self {
        Self::new(None)
    }
}

impl WorktreeManager {
    pub fn new(base_dir: Option<PathBuf>) -> Self {
        let dir = base_dir.unwrap_or_else(default_base_dir);
        fs::create_dir_all(&dir).expect("failed to initialize worktree directory");
        Self {
            git: GitService::new(),
            base_dir: Arc::new(dir),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub async fn ensure_worktree(
        &self,
        repo_path: impl AsRef<Path>,
        mut options: EnsureOptions,
    ) -> Result<WorktreeHandle, WorktreeError> {
        let repo_path = repo_path.as_ref().to_path_buf();
        if options.branch_name.trim().is_empty() {
            return Err(WorktreeError::InvalidArgument(
                "branch name is required".into(),
            ));
        }

        let requested_path = options.worktree_path.take();
        let mut worktree_path = requested_path
            .clone()
            .unwrap_or_else(|| self.base_dir.join(&options.branch_name));
        // Git resolves a relative path against the repository, every other
        // step against this process's working directory: the checkout would
        // land inside the repository and the next step fail to find it.
        if !worktree_path.is_absolute() {
            return Err(WorktreeError::InvalidArgument(format!(
                "worktree path `{}` is not absolute; set TMPDIR or CHRO_WORKTREE_DIR to an absolute directory",
                worktree_path.display()
            )));
        }
        let use_default_path = requested_path.is_none();

        if let Some(existing_path) = self
            .find_worktree_for_branch(&repo_path, &options.branch_name)
            .await?
        {
            let existing_normalized =
                canonicalize_if_exists(&existing_path).unwrap_or(existing_path.clone());
            let desired_normalized =
                canonicalize_if_exists(&worktree_path).unwrap_or_else(|| worktree_path.clone());
            if existing_normalized != desired_normalized {
                if use_default_path {
                    tracing::info!(
                        branch = %options.branch_name,
                        existing = %existing_path.display(),
                        desired = %worktree_path.display(),
                        "branch already checked out at different path; reusing existing worktree"
                    );
                    worktree_path = existing_path;
                } else {
                    return Err(WorktreeError::InvalidArgument(format!(
                        "branch `{}` already checked out at {}",
                        options.branch_name,
                        existing_path.display()
                    )));
                }
            }
        }
        let lock = acquire_lock(&worktree_path).await;

        if options.create_branch {
            self.git.ensure_branch_exists(
                &repo_path,
                &options.branch_name,
                options.base_branch.as_deref(),
            )?;
        }

        let ready = self.is_worktree_ready(&repo_path, &worktree_path).await?;
        let freshly_created = if ready {
            false
        } else {
            self.recreate_worktree(&repo_path, &worktree_path, &options.branch_name)
                .await?;
            true
        };

        drop(lock);
        Ok(WorktreeHandle {
            path: worktree_path,
            branch: options.branch_name,
            freshly_created,
        })
    }

    pub async fn cleanup_worktree(
        &self,
        worktree_path: impl AsRef<Path>,
        repo_path: Option<impl AsRef<Path>>,
    ) -> Result<(), WorktreeError> {
        self.cleanup_worktree_if(worktree_path, repo_path, || async { true })
            .await
            .map(|_| ())
    }

    /// Remove the worktree only if `removable` still says so once the path
    /// lock is held, and report whether it was removed.
    ///
    /// Provisioning takes the same lock, so a decision made earlier (this
    /// worktree is unused) can be confirmed against anything that claimed the
    /// path in the meantime before the files go.
    pub async fn cleanup_worktree_if<F, Fut>(
        &self,
        worktree_path: impl AsRef<Path>,
        repo_path: Option<impl AsRef<Path>>,
        removable: F,
    ) -> Result<bool, WorktreeError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let worktree_path = worktree_path.as_ref().to_path_buf();
        let repo_path = repo_path.map(|path| path.as_ref().to_path_buf());
        let lock = acquire_lock(&worktree_path).await;
        if !removable().await {
            return Ok(false);
        }
        let result = self.remove_worktree(&worktree_path, repo_path).await;
        drop(lock);
        result.map(|()| true)
    }

    /// Cleanup without taking the path lock, for callers that already hold it.
    async fn remove_worktree(
        &self,
        worktree_path: &Path,
        repo_path: Option<PathBuf>,
    ) -> Result<(), WorktreeError> {
        if !self.is_within_base_dir(worktree_path) {
            return Err(WorktreeError::InvalidArgument(format!(
                "worktree path outside base dir: {}",
                worktree_path.display()
            )));
        }

        let repo = match repo_path {
            Some(path) => path,
            None => match infer_repo_from_worktree(worktree_path).await? {
                Some(path) => path,
                None => {
                    if worktree_path.exists() {
                        remove_dir_recursive(worktree_path).await?;
                    }
                    return Ok(());
                }
            },
        };

        let _ = run_git_command(
            &repo,
            &["worktree", "remove", "--force", path_to_arg(worktree_path)],
        )
        .await;
        force_remove_metadata(&repo, worktree_path)?;
        remove_dir_recursive(worktree_path).await?;
        self.prune_registrations(&repo).await?;
        Ok(())
    }

    pub async fn list_registered_worktrees(
        &self,
        repo_path: impl AsRef<Path>,
    ) -> Result<Vec<PathBuf>, WorktreeError> {
        let repo_path = repo_path.as_ref().to_path_buf();
        let git = self.git.clone();
        let paths = tokio::task::spawn_blocking(move || git.live_worktree_paths(&repo_path))
            .await
            .map_err(|err| WorktreeError::Join(err.to_string()))??;
        Ok(paths
            .iter()
            .filter_map(|path| canonicalize_if_exists(path))
            .collect())
    }

    async fn prune_registrations(&self, repo_path: &Path) -> Result<(), WorktreeError> {
        let repo_path = repo_path.to_path_buf();
        let git = self.git.clone();
        tokio::task::spawn_blocking(move || git.prune_worktrees(&repo_path))
            .await
            .map_err(|err| WorktreeError::Join(err.to_string()))??;
        Ok(())
    }

    /// Removes every registered worktree that is not part of `keep_paths`.
    pub async fn cleanup_stale_worktrees<I, P>(
        &self,
        repo_path: impl AsRef<Path>,
        keep_paths: I,
    ) -> Result<Vec<PathBuf>, WorktreeError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let repo_path = repo_path.as_ref().to_path_buf();
        let keep: HashSet<PathBuf> = keep_paths
            .into_iter()
            .filter_map(|p| canonicalize_if_exists(p.as_ref()))
            .collect();
        let registered = self.list_registered_worktrees(&repo_path).await?;
        let mut cleaned = Vec::new();
        for path in registered {
            if keep.contains(&path) {
                continue;
            }
            self.cleanup_worktree(&path, Some(&repo_path)).await?;
            cleaned.push(path);
        }
        Ok(cleaned)
    }

    async fn recreate_worktree(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        branch: &str,
    ) -> Result<(), WorktreeError> {
        if worktree_path.exists() {
            self.remove_worktree(worktree_path, Some(repo_path.to_path_buf()))
                .await?;
        } else {
            self.prune_registrations(repo_path).await?;
        }

        if let Some(existing_path) = self.find_worktree_for_branch(repo_path, branch).await? {
            if existing_path != worktree_path {
                tracing::warn!(
                    branch = %branch,
                    existing = %existing_path.display(),
                    desired = %worktree_path.display(),
                    "branch already checked out at different path; refusing to delete existing worktree"
                );
                return Err(WorktreeError::InvalidArgument(format!(
                    "branch already checked out at {}",
                    existing_path.display()
                )));
            }
        }

        if let Some(parent) = worktree_path.parent() {
            let parent = parent.to_path_buf();
            tokio::task::spawn_blocking(move || fs::create_dir_all(parent))
                .await
                .map_err(|err| WorktreeError::Join(err.to_string()))??;
        }

        if let Err(error) = checkout::add_worktree(repo_path, worktree_path, branch).await {
            // As `git worktree add` does, a checkout that did not finish is
            // removed, so the next provision cannot take it for a ready one.
            if let Err(cleanup) = self
                .remove_worktree(worktree_path, Some(repo_path.to_path_buf()))
                .await
            {
                tracing::warn!(
                    worktree = %worktree_path.display(),
                    error = %cleanup,
                    "could not remove a worktree whose checkout failed"
                );
            }
            return Err(error);
        }
        // A failing hook fails provisioning but, as with git, keeps the
        // complete checkout.
        checkout::run_post_checkout_hook(worktree_path).await
    }

    /// Find the path of an existing worktree that has the given branch checked out.
    async fn find_worktree_for_branch(
        &self,
        repo_path: &Path,
        branch: &str,
    ) -> Result<Option<PathBuf>, WorktreeError> {
        let repo_path = repo_path.to_path_buf();
        let branch = branch.to_string();
        let git = self.git.clone();
        tokio::task::spawn_blocking(move || git.worktree_for_branch(&repo_path, &branch))
            .await
            .map_err(|err| WorktreeError::Join(err.to_string()))
    }

    async fn is_worktree_ready(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
    ) -> Result<bool, WorktreeError> {
        if !worktree_path.exists() {
            return Ok(false);
        }
        let canonical = match canonicalize_if_exists(worktree_path) {
            Some(path) => path,
            None => return Ok(false),
        };
        if !self.git.is_repository(&canonical) {
            return Ok(false);
        }
        let registered = self.list_registered_worktrees(repo_path).await?;
        Ok(registered.iter().any(|entry| entry == &canonical))
    }

    /// Whether `path` lives under the directory chro creates worktrees in.
    /// Sessions that run in a project root or a chat folder record that
    /// directory too, and only paths chro created are its to remove.
    pub fn is_within_base_dir(&self, path: &Path) -> bool {
        let base_dir = canonicalize_if_exists(self.base_dir.as_ref())
            .unwrap_or_else(|| self.base_dir.as_ref().to_path_buf());
        let candidate = canonicalize_if_exists(path).unwrap_or_else(|| path.to_path_buf());
        candidate.starts_with(&base_dir)
    }
}

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Git(#[from] git::GitServiceError),
    #[error("git command `{command}` failed: {stderr}")]
    GitCommand { command: String, stderr: String },
    #[error("task join error: {0}")]
    Join(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

async fn run_git_command(repo_path: &Path, args: &[&str]) -> Result<(), WorktreeError> {
    let repo = repo_path.to_path_buf();
    let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        let argv = argv.iter().map(String::as_str).collect::<Vec<_>>();
        git_output(&repo, &argv, None).map(|_| ())
    })
    .await
    .map_err(|err| WorktreeError::Join(err.to_string()))?
}

/// Run git in `cwd`, feeding it `input`, and return its stdout.
fn git_output(cwd: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, WorktreeError> {
    let mut command = process::std_command("git");
    command
        .current_dir(cwd)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some(input) = input {
        // Dropping stdin after the write closes it, so git sees the end.
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(input)?;
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(WorktreeError::GitCommand {
            command: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

async fn infer_repo_from_worktree(worktree_path: &Path) -> Result<Option<PathBuf>, WorktreeError> {
    if !worktree_path.exists() {
        return Ok(None);
    }

    let worktree = worktree_path.to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        process::std_command("git")
            .arg("rev-parse")
            .arg("--git-common-dir")
            .current_dir(worktree)
            .output()
    })
    .await
    .map_err(|err| WorktreeError::Join(err.to_string()))??;

    if !output.status.success() {
        return Ok(None);
    }

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() {
        return Ok(None);
    }

    let git_dir = PathBuf::from(stdout);
    if git_dir.ends_with(".git") {
        Ok(git_dir.parent().map(PathBuf::from))
    } else {
        Ok(Some(git_dir))
    }
}

fn force_remove_metadata(repo_path: &Path, worktree_path: &Path) -> Result<(), WorktreeError> {
    let name = worktree_path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| WorktreeError::InvalidArgument("worktree path missing file name".into()))?;
    let git_dir = resolve_git_dir(repo_path);
    let metadata_path = git_dir.join("worktrees").join(name);
    if metadata_path.exists() {
        fs::remove_dir_all(metadata_path)?;
    }
    Ok(())
}

fn resolve_git_dir(repo_path: &Path) -> PathBuf {
    let git_dir = repo_path.join(".git");
    if git_dir.is_dir() {
        return git_dir;
    }

    if git_dir.is_file() {
        if let Ok(contents) = fs::read_to_string(&git_dir) {
            if let Some(rest) = contents.lines().find(|line| line.starts_with("gitdir:")) {
                if let Some(path) = rest.split_once(':').map(|(_, value)| value.trim()) {
                    let resolved = PathBuf::from(path);
                    if resolved.is_absolute() {
                        return resolved;
                    }
                    return git_dir
                        .parent()
                        .map(|parent| parent.join(&resolved))
                        .unwrap_or(resolved);
                }
            }
        }
    }

    git_dir
}

fn canonicalize_if_exists(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        path.canonicalize().ok()
    } else {
        None
    }
}

async fn remove_dir_recursive(path: &Path) -> Result<(), WorktreeError> {
    if !path.exists() {
        return Ok(());
    }
    let target = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if target.exists() {
            fs::remove_dir_all(target)?;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(|err| WorktreeError::Join(err.to_string()))??;
    Ok(())
}

async fn acquire_lock(path: &Path) -> OwnedMutexGuard<()> {
    let key = path.to_path_buf();
    let lock = {
        let mut map = WORKTREE_LOCKS.lock().await;
        map.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    lock.lock_owned().await
}

/// Bytes removing `path` would free, counting everything beneath it.
///
/// Symlinks are not followed: removing the directory frees only what is
/// inside it, and a link to a shared `node_modules` or back up the tree would
/// otherwise be counted (or walked forever). Files count the storage that is
/// theirs alone where the filesystem can say (a clone of a source checkout's
/// file shares its blocks and frees almost nothing), and allocated blocks
/// elsewhere, so sparse files and small-file overhead count as the filesystem
/// does. A missing or unreadable path counts as zero.
pub fn disk_usage(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_file() {
        return clone::shared_file_private_size(path).unwrap_or_else(|| allocated_bytes(&metadata));
    }
    let own = allocated_bytes(&metadata);
    if !metadata.is_dir() {
        return own;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return own;
    };
    own + entries
        .flatten()
        .map(|entry| disk_usage(&entry.path()))
        .sum::<u64>()
}

#[cfg(unix)]
fn allocated_bytes(metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.blocks() * 512
}

#[cfg(not(unix))]
fn allocated_bytes(metadata: &fs::Metadata) -> u64 {
    metadata.len()
}

fn path_to_arg(path: &Path) -> &str {
    path.to_str().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_handles_symbols() {
        assert_eq!(slugify_title("Hello World!!"), "hello-world");
        assert_eq!(slugify_title("  "), "task");
    }

    #[test]
    fn branch_name_uses_short_id() {
        let name = generate_attempt_branch_name(
            "Implement Feature",
            "123e4567-e89b-12d3-a456-426614174000",
        );
        assert!(name.starts_with("ch/123e"));
    }

    #[test]
    fn resolve_path_uses_base_dir() {
        let base = PathBuf::from("/tmp/worktrees");
        let resolved = resolve_worktree_path(&base, "Fix bug", "abcd-1234");
        assert!(resolved.starts_with(&base));
    }

    fn git(cwd: &Path, args: &[&str]) {
        let status = process::std_command("git")
            .current_dir(cwd)
            .args(args)
            .status()
            .expect("git should be available");
        assert!(status.success(), "git {args:?} failed in {cwd:?}");
    }

    fn repo_and_base() -> (tempfile::TempDir, PathBuf, WorktreeManager) {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let base = temp.path().join("worktrees");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.email", "tester@example.com"]);
        git(&repo, &["config", "user.name", "tester"]);
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "init"]);
        let manager = WorktreeManager::new(Some(base));
        (temp, repo, manager)
    }

    /// A relative base (an empty `TMPDIR` makes the default one
    /// `chro/worktrees`) would be resolved against the repository by git and
    /// against the server's working directory by everything else: the
    /// worktree lands inside the repository and the next step fails with
    /// "No such file or directory". Refuse before touching the repository.
    #[tokio::test]
    async fn relative_base_is_refused_before_touching_the_repository() {
        let (_temp, repo, _manager) = repo_and_base();
        let manager = WorktreeManager {
            git: GitService::new(),
            base_dir: Arc::new(PathBuf::from("chro/worktrees")),
        };

        let error = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/rel").create_branch())
            .await
            .expect_err("a relative worktree path must be refused");

        assert!(
            matches!(&error, WorktreeError::InvalidArgument(message) if message.contains("chro/worktrees/ch/rel")),
            "unexpected error: {error}"
        );
        assert!(!repo.join("chro").exists());
        assert!(manager
            .find_worktree_for_branch(&repo, "ch/rel")
            .await
            .unwrap()
            .is_none());
        let branch = process::std_command("git")
            .current_dir(&repo)
            .args(["rev-parse", "--verify", "--quiet", "refs/heads/ch/rel"])
            .status()
            .expect("git should be available");
        assert!(!branch.success(), "the branch must not be created");
    }

    #[tokio::test]
    async fn residue_without_a_git_file_is_rebuilt() {
        let (_temp, repo, manager) = repo_and_base();
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/76fe-vela").create_branch())
            .await
            .expect("first provision");
        fs::remove_file(handle.path.join(".git")).unwrap();

        let rebuilt = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/76fe-vela"))
            .await
            .expect("broken worktree should be rebuilt");

        assert_eq!(rebuilt.path, handle.path);
        assert!(rebuilt.freshly_created);
        assert!(manager.git.is_repository(&rebuilt.path));
        assert_eq!(
            manager.git.get_current_branch(&rebuilt.path).unwrap(),
            "ch/76fe-vela"
        );
    }

    #[tokio::test]
    async fn deleted_checkout_does_not_keep_its_branch_reserved() {
        let (_temp, repo, manager) = repo_and_base();
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/gone").create_branch())
            .await
            .expect("first provision");
        fs::remove_dir_all(&handle.path).unwrap();

        let rebuilt = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/gone"))
            .await
            .expect("deleted worktree should be rebuilt");

        assert!(manager.git.is_repository(&rebuilt.path));
        assert_eq!(
            manager.git.get_current_branch(&rebuilt.path).unwrap(),
            "ch/gone"
        );
    }

    #[tokio::test]
    async fn cleanup_leaves_no_registration_behind() {
        let (_temp, repo, manager) = repo_and_base();
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/cleanup").create_branch())
            .await
            .expect("first provision");
        manager
            .cleanup_worktree(&handle.path, Some(&repo))
            .await
            .expect("cleanup");

        assert!(manager
            .find_worktree_for_branch(&repo, "ch/cleanup")
            .await
            .unwrap()
            .is_none());
    }
    /// The guard runs under the path lock, so a session that comes back for
    /// the worktree between choosing it and removing it keeps it.
    #[tokio::test]
    async fn guarded_cleanup_keeps_the_worktree_when_the_guard_refuses() {
        let (_tmp, repo, manager) = repo_and_base();
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/guarded").create_branch())
            .await
            .expect("provision");

        let removed = manager
            .cleanup_worktree_if(&handle.path, Some(&repo), || async { false })
            .await
            .expect("guarded cleanup");
        assert!(!removed);
        assert!(manager.git.is_repository(&handle.path));

        let removed = manager
            .cleanup_worktree_if(&handle.path, Some(&repo), || async { true })
            .await
            .expect("guarded cleanup");
        assert!(removed);
        assert!(!handle.path.exists());
    }

    fn git_stdout(cwd: &Path, args: &[&str]) -> String {
        let output = process::std_command("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("git should be available");
        assert!(output.status.success(), "git {args:?} failed in {cwd:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn assert_clean(worktree: &Path) {
        assert_eq!(
            git_stdout(
                worktree,
                &["status", "--porcelain", "--untracked-files=all"]
            ),
            "",
            "a fresh worktree must match its branch exactly"
        );
    }

    /// Every kind of entry a tree can hold comes out as git itself would write
    /// it: plain and executable files, nested directories, symlinks.
    #[tokio::test]
    async fn provisioned_worktree_matches_the_branch() {
        let (_tmp, repo, manager) = repo_and_base();
        fs::create_dir_all(repo.join("docs/deep")).unwrap();
        fs::write(repo.join("docs/deep/page.md"), "page\n").unwrap();
        fs::write(repo.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("docs/deep/page.md", repo.join("link.md")).unwrap();
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "tree"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/shape").create_branch())
            .await
            .expect("provision");

        assert_clean(&handle.path);
        assert_eq!(
            fs::read_to_string(handle.path.join("docs/deep/page.md")).unwrap(),
            "page\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(handle.path.join("run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "executable bit must survive");
            assert_eq!(
                fs::read_link(handle.path.join("link.md")).unwrap(),
                PathBuf::from("docs/deep/page.md")
            );
        }
    }

    /// Files the source checkout already holds at the branch's content are
    /// shared with it instead of written again, so a session's worktree costs
    /// only what the session changes.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn unchanged_files_share_storage_with_the_source_checkout() {
        let (_tmp, repo, manager) = repo_and_base();
        let payload: Vec<u8> = (0..4 * 1024 * 1024u32)
            .map(|i| (i * 7 % 251) as u8)
            .collect();
        fs::write(repo.join("capture.png"), &payload).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "capture"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/shared").create_branch())
            .await
            .expect("provision");

        assert_clean(&handle.path);
        assert_eq!(fs::read(handle.path.join("capture.png")).unwrap(), payload);
        let usage = disk_usage(&handle.path);
        assert!(
            usage < 1024 * 1024,
            "a 4 MB file identical to the source must not be stored again (usage {usage})"
        );

        // Writing to the worktree's copy must leave the source untouched.
        fs::write(handle.path.join("capture.png"), b"edited").unwrap();
        assert_eq!(fs::read(repo.join("capture.png")).unwrap(), payload);
    }

    /// Uncommitted work in the source checkout, staged or not, is not the
    /// branch's content and must not reach the new worktree.
    #[tokio::test]
    async fn uncommitted_source_edits_stay_out_of_the_worktree() {
        let (_tmp, repo, manager) = repo_and_base();
        fs::write(repo.join("staged.txt"), "committed\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "files"]);
        // Same length as the committed text, so only the content differs.
        fs::write(repo.join("README.md"), "HELLO\n").unwrap();
        fs::write(repo.join("staged.txt"), "in index\n").unwrap();
        git(&repo, &["add", "staged.txt"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/isolated").create_branch())
            .await
            .expect("provision");

        assert_clean(&handle.path);
        assert_eq!(
            fs::read_to_string(handle.path.join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            fs::read_to_string(handle.path.join("staged.txt")).unwrap(),
            "committed\n"
        );
    }

    /// A branch that moved past the source checkout gets its own content for
    /// what changed, and files it removed do not appear.
    #[tokio::test]
    async fn branch_ahead_of_the_source_gets_its_own_content() {
        let (_tmp, repo, manager) = repo_and_base();
        fs::write(repo.join("removed.txt"), "old\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "base"]);
        git(&repo, &["checkout", "-q", "-b", "ch/ahead"]);
        fs::write(repo.join("README.md"), "branch\n").unwrap();
        fs::write(repo.join("added.txt"), "new\n").unwrap();
        fs::remove_file(repo.join("removed.txt")).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "ahead"]);
        git(&repo, &["checkout", "-q", "main"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/ahead"))
            .await
            .expect("provision");

        assert_clean(&handle.path);
        assert_eq!(
            fs::read_to_string(handle.path.join("README.md")).unwrap(),
            "branch\n"
        );
        assert_eq!(
            fs::read_to_string(handle.path.join("added.txt")).unwrap(),
            "new\n"
        );
        assert!(!handle.path.join("removed.txt").exists());
    }

    /// Files under a clean/smudge filter (LFS works this way) hold the
    /// smudged form on disk, which hashes back to the committed blob only
    /// through the filter. They must come out smudged and clean.
    #[cfg(unix)]
    #[tokio::test]
    async fn filtered_files_come_out_smudged() {
        let (_tmp, repo, manager) = repo_and_base();
        git(&repo, &["config", "filter.upper.clean", "tr A-Z a-z"]);
        git(&repo, &["config", "filter.upper.smudge", "tr a-z A-Z"]);
        fs::write(repo.join(".gitattributes"), "*.up filter=upper\n").unwrap();
        fs::write(repo.join("note.up"), "shout\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "filtered"]);
        fs::remove_file(repo.join("note.up")).unwrap();
        git(&repo, &["checkout", "--", "note.up"]);
        assert_eq!(fs::read_to_string(repo.join("note.up")).unwrap(), "SHOUT\n");

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/filtered").create_branch())
            .await
            .expect("provision");

        assert_clean(&handle.path);
        assert_eq!(
            fs::read_to_string(handle.path.join("note.up")).unwrap(),
            "SHOUT\n"
        );
    }

    /// A checkout that fails partway must not stay registered: the next
    /// provision would take the half-written tree for a ready worktree.
    /// `git worktree add` removes it the same way.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_checkout_leaves_nothing_behind() {
        let (_tmp, repo, manager) = repo_and_base();
        git(&repo, &["config", "filter.strict.clean", "cat"]);
        git(&repo, &["config", "filter.strict.smudge", "false"]);
        git(&repo, &["config", "filter.strict.required", "true"]);
        git(&repo, &["checkout", "-q", "-b", "ch/strict"]);
        fs::write(repo.join(".gitattributes"), "*.strict filter=strict\n").unwrap();
        fs::write(repo.join("data.strict"), "payload\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "strict"]);
        // The source checkout does not hold the file, so it must be smudged.
        git(&repo, &["checkout", "-q", "main"]);

        let failed = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/strict"))
            .await;

        assert!(
            failed.is_err(),
            "a required filter that fails must fail provisioning"
        );
        assert!(!manager.base_dir().join("ch/strict").exists());
        assert!(manager
            .find_worktree_for_branch(&repo, "ch/strict")
            .await
            .unwrap()
            .is_none());

        git(&repo, &["config", "filter.strict.smudge", "cat"]);
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/strict"))
            .await
            .expect("provisioning works once the filter does");
        assert_clean(&handle.path);
        assert_eq!(
            fs::read_to_string(handle.path.join("data.strict")).unwrap(),
            "payload\n"
        );
    }

    /// A nested repository is recorded as a gitlink, which a checkout leaves
    /// as an empty directory. Its files in the source must not be copied in.
    #[tokio::test]
    async fn gitlinks_stay_empty() {
        let (_tmp, repo, manager) = repo_and_base();
        let nested = repo.join("vendor/lib");
        fs::create_dir_all(&nested).unwrap();
        git(&nested, &["init", "-q", "-b", "main"]);
        git(&nested, &["config", "user.email", "tester@example.com"]);
        git(&nested, &["config", "user.name", "tester"]);
        fs::write(nested.join("lib.rs"), "pub fn f() {}\n").unwrap();
        git(&nested, &["add", "-A"]);
        git(&nested, &["commit", "-q", "-m", "lib"]);
        git(&repo, &["add", "vendor/lib"]);
        git(&repo, &["commit", "-q", "-m", "gitlink"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/gitlink").create_branch())
            .await
            .expect("provision");

        let inside = handle.path.join("vendor/lib");
        assert!(inside.is_dir(), "the gitlink's directory exists");
        assert_eq!(fs::read_dir(&inside).unwrap().count(), 0);
    }

    /// `git worktree add` runs post-checkout with a null old head, the new
    /// head and the branch flag; projects rely on it to finish their setup.
    #[cfg(unix)]
    #[tokio::test]
    async fn post_checkout_hook_runs_as_git_worktree_add_runs_it() {
        let (_tmp, repo, manager) = repo_and_base();
        let hook = repo.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho \"$1 $2 $3\" > hook-args.txt\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let head = git_stdout(&repo, &["rev-parse", "HEAD"]);

        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/hooked").create_branch())
            .await
            .expect("provision");

        let args = fs::read_to_string(handle.path.join("hook-args.txt")).unwrap();
        assert_eq!(args.trim(), format!("{} {head} 1", "0".repeat(head.len())));
    }

    /// A clone shares its storage with the original until either is written,
    /// so removing it frees almost nothing and it must count that way.
    #[cfg(target_os = "macos")]
    #[test]
    fn disk_usage_counts_only_unshared_storage() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("original.bin");
        let bytes = vec![3u8; 2 * 1024 * 1024];
        fs::write(&original, &bytes).unwrap();
        let worktree = tmp.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        clone::clone_file(&original, &worktree.join("clone.bin")).expect("APFS clone");
        // Written out, not `fs::copy`: on macOS that clones too.
        fs::write(worktree.join("copy.bin"), &bytes).unwrap();

        let usage = disk_usage(&worktree);

        assert!(
            usage >= 2 * 1024 * 1024,
            "the plain copy counts in full ({usage})"
        );
        assert!(
            usage < 2 * 1024 * 1024 + 256 * 1024,
            "the clone adds nothing ({usage})"
        );
    }

    #[test]
    fn disk_usage_counts_nested_files() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("a/b")).unwrap();
        fs::write(tmp.path().join("a/b/big.bin"), vec![1u8; 256 * 1024]).unwrap();
        fs::write(tmp.path().join("small.txt"), "x").unwrap();

        let usage = disk_usage(tmp.path());

        assert!(usage >= 256 * 1024, "usage {usage}");
        assert!(usage < 1024 * 1024, "usage {usage}");
    }

    /// Removing a worktree frees only what is inside it, so a symlink (a
    /// shared `node_modules`, say) must not be followed into its target.
    #[cfg(unix)]
    #[test]
    fn disk_usage_does_not_follow_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        let inside = tmp.path().join("inside");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&inside).unwrap();
        fs::write(outside.join("big.bin"), vec![1u8; 1024 * 1024]).unwrap();
        std::os::unix::fs::symlink(&outside, inside.join("node_modules")).unwrap();
        std::os::unix::fs::symlink(&inside, inside.join("loop")).unwrap();

        assert!(disk_usage(&inside) < 64 * 1024);
    }

    #[test]
    fn disk_usage_of_a_missing_path_is_zero() {
        assert_eq!(disk_usage(Path::new("/nonexistent/chro/worktree")), 0);
    }
}
