use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

mod checkout;
mod clone;

use db::models::task::{Worktree, WorktreeDeletePolicy};
use git::GitService;
use once_cell::sync::Lazy;
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use uuid::Uuid;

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

/// Directory name used for storing a particular attempt's worktree.
pub fn worktree_dir_name(task_title: &str, attempt_id: &str) -> String {
    format!("{}-{}", attempt_id, slugify_title(task_title))
}

/// Generates an attempt branch name using its complete identity.
pub fn generate_attempt_branch_name(task_title: &str, attempt_id: &str) -> String {
    format!(
        "ch/{short}-{slug}",
        short = attempt_id,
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
    pub owner_session: Option<Uuid>,
    pub base_branch: Option<String>,
    pub worktree_path: Option<PathBuf>,
    pub create_branch: bool,
}

impl EnsureOptions {
    pub fn new(branch: impl Into<String>) -> Self {
        Self {
            branch_name: branch.into(),
            owner_session: None,
            base_branch: None,
            worktree_path: None,
            create_branch: false,
        }
    }

    pub fn with_owner(mut self, session: Uuid) -> Self {
        self.owner_session = Some(session);
        self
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

/// Explicit session deletion follows a reviewed delete plan. Automatic
/// cleanup never removes unique files, regardless of the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteAuthority {
    Automatic,
    UserConfirmed,
}

/// Manager responsible for creating, reusing, and cleaning Chro worktrees.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    git: GitService,
    base_dir: Arc<PathBuf>,
    pool: sqlx::SqlitePool,
}

impl WorktreeManager {
    pub fn new(base_dir: Option<PathBuf>, pool: sqlx::SqlitePool) -> Self {
        Self {
            git: GitService::new(),
            base_dir: Arc::new(base_dir.unwrap_or_else(default_base_dir)),
            pool,
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub async fn ensure_worktree(
        &self,
        repo_path: impl AsRef<Path>,
        options: EnsureOptions,
    ) -> Result<WorktreeHandle, WorktreeError> {
        let repo = repo_path.as_ref().to_path_buf();
        if options.branch_name.trim().is_empty() {
            return Err(WorktreeError::InvalidArgument(
                "branch name is required".into(),
            ));
        }
        let mut path = options
            .worktree_path
            .clone()
            .unwrap_or_else(|| self.base_dir.join(&options.branch_name));
        if !path.is_absolute() {
            return Err(WorktreeError::InvalidArgument(format!(
                "worktree path `{}` is not absolute",
                path.display()
            )));
        }
        let pool = &self.pool;
        let owner = options
            .owner_session
            .ok_or(WorktreeError::OwnershipMismatch)?;
        if options.worktree_path.is_none() {
            if let Some(record) =
                Worktree::for_branch(pool, &repo.to_string_lossy(), &options.branch_name).await?
            {
                if let Some(recorded) = record.path {
                    path = PathBuf::from(recorded);
                }
            } else if let Some(existing) = blocking({
                let repo = repo.clone();
                let branch = options.branch_name.clone();
                let git = self.git.clone();
                move || Ok(git.worktree_for_branch(&repo, &branch))
            })
            .await?
            {
                path = existing;
            }
        }
        let owned = self.record_for_path(&path).await?;
        if let Some(recorded) = owned.as_ref().and_then(|record| record.path.as_ref()) {
            path = PathBuf::from(recorded);
        }
        let _lock = acquire_lock(&path).await;
        // A legacy short name is reusable only by its recorded owner. The
        // branch lookup above is never itself evidence of ownership.
        let recorded_repo = owned.as_ref().map(|record| record.git_repo_path.clone());
        if let Some(recorded) = &recorded_repo {
            let expected = PathBuf::from(recorded);
            let actual = repo.clone();
            if !blocking(move || Ok(normalized(&expected) == normalized(&actual))).await? {
                return Err(WorktreeError::OwnershipMismatch);
            }
        }
        let registry_repo = recorded_repo.unwrap_or_else(|| repo.to_string_lossy().into_owned());
        let exists = blocking({
            let path = path.clone();
            let repo = repo.clone();
            let branch = options.branch_name.clone();
            move || {
                Ok(path.exists()
                    || git_output(
                        &repo,
                        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
                        None,
                    )
                    .is_ok())
            }
        })
        .await?;
        if !Worktree::register_use(
            pool,
            &path.to_string_lossy(),
            &registry_repo,
            &options.branch_name,
            owner,
            !exists && owned.is_none(),
        )
        .await?
        {
            return Err(WorktreeError::OwnershipMismatch);
        }
        let manager = self.clone();
        let claimed = path.to_string_lossy().into_owned();
        let result = blocking(move || manager.ensure_blocking(&repo, path, options)).await;
        Worktree::finish_create(&self.pool, &claimed).await?;
        result
    }

    async fn record_for_path(&self, path: &Path) -> Result<Option<Worktree>, WorktreeError> {
        if let Some(record) = Worktree::get(&self.pool, &path.to_string_lossy()).await? {
            return Ok(Some(record));
        }
        let records = Worktree::list(&self.pool).await?;
        let path = path.to_path_buf();
        blocking(move || {
            let path = normalized(&path);
            Ok(records.into_iter().find(|record| {
                record
                    .path
                    .as_ref()
                    .is_some_and(|recorded| normalized(Path::new(recorded)) == path)
            }))
        })
        .await
    }

    fn ensure_blocking(
        &self,
        repo: &Path,
        path: PathBuf,
        options: EnsureOptions,
    ) -> Result<WorktreeHandle, WorktreeError> {
        if let Some(existing) = self.git.worktree_for_branch(repo, &options.branch_name) {
            if normalized(&existing) != normalized(&path) {
                // A configured database has already resolved the recorded
                // path. Never adopt a different checkout by branch alone.
                return Err(WorktreeError::OwnershipMismatch);
            }
        }
        if options.create_branch {
            self.git.ensure_branch_exists(
                repo,
                &options.branch_name,
                options.base_branch.as_deref(),
            )?;
        }
        let ready = path.exists()
            && self.git.is_repository(&path)
            && self
                .git
                .live_worktree_paths(repo)?
                .iter()
                .any(|registered| normalized(registered) == normalized(&path));
        if ready {
            if self.git.get_current_branch(&path)? != options.branch_name {
                return Err(WorktreeError::OwnershipMismatch);
            }
        } else {
            // A broken registration can contain the user's only copy. It
            // needs repair by its owner, never removal during provisioning.
            if path.exists() {
                return Err(WorktreeError::ProtectedFiles);
            }
            self.git.prune_worktrees(repo)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Err(error) = checkout::add_worktree_blocking(repo, &path, &options.branch_name) {
                // Only this invocation created these partial files, and the
                // path lock has not been released to any caller or hook.
                let _ = git_output(
                    repo,
                    &["worktree", "remove", "--force", path_to_arg(&path)],
                    None,
                );
                return Err(error);
            }
            checkout::run_post_checkout_hook_blocking(&path)?;
        }
        Ok(WorktreeHandle {
            path,
            branch: options.branch_name,
            freshly_created: !ready,
        })
    }

    pub async fn cleanup_worktree(
        &self,
        worktree_path: impl AsRef<Path>,
        repo_path: Option<impl AsRef<Path>>,
    ) -> Result<(), WorktreeError> {
        if self
            .delete(
                worktree_path.as_ref(),
                repo_path.map(|p| p.as_ref().to_path_buf()),
                WorktreeDeletePolicy::Finished,
                DeleteAuthority::Automatic,
                None::<fn() -> std::future::Ready<bool>>,
            )
            .await?
        {
            Ok(())
        } else {
            Err(WorktreeError::InUse)
        }
    }

    pub async fn cleanup_confirmed_worktree(
        &self,
        path: &Path,
        repo: &Path,
        owner: Uuid,
    ) -> Result<bool, WorktreeError> {
        self.delete(
            path,
            Some(repo.to_path_buf()),
            WorktreeDeletePolicy::Session(owner),
            DeleteAuthority::UserConfirmed,
            None::<fn() -> std::future::Ready<bool>>,
        )
        .await
    }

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
        self.delete(
            worktree_path.as_ref(),
            repo_path.map(|p| p.as_ref().to_path_buf()),
            WorktreeDeletePolicy::Archived,
            DeleteAuthority::Automatic,
            Some(removable),
        )
        .await
    }

    pub async fn cleanup_expired_worktree(
        &self,
        path: &Path,
        repo: &Path,
    ) -> Result<bool, WorktreeError> {
        self.delete(
            path,
            Some(repo.to_path_buf()),
            WorktreeDeletePolicy::Expired,
            DeleteAuthority::Automatic,
            None::<fn() -> std::future::Ready<bool>>,
        )
        .await
    }

    /// All removal policies share the same reservation, file protection and
    /// final metadata update. A failed check releases the reservation.
    async fn delete<F, Fut>(
        &self,
        path: &Path,
        repo: Option<PathBuf>,
        policy: WorktreeDeletePolicy,
        authority: DeleteAuthority,
        guard: Option<F>,
    ) -> Result<bool, WorktreeError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let _lock = acquire_lock(path).await;
        if let Some(guard) = guard {
            if !guard().await {
                return Ok(false);
            }
        }
        let record = self
            .record_for_path(path)
            .await?
            .ok_or(WorktreeError::UnknownWorktree)?;
        if let Some(repo) = repo {
            let recorded = PathBuf::from(&record.git_repo_path);
            if !blocking(move || Ok(normalized(&repo) == normalized(&recorded))).await? {
                return Err(WorktreeError::OwnershipMismatch);
            }
        }
        let recorded_path = record.path.ok_or(WorktreeError::UnknownWorktree)?;
        if !Worktree::reserve_for_delete(&self.pool, &recorded_path, policy).await? {
            return Ok(false);
        }
        let repo = Some(PathBuf::from(record.git_repo_path));
        let manager = self.clone();
        let target = path.to_path_buf();
        let result = blocking(move || manager.remove_blocking(&target, repo, authority)).await;
        Worktree::finish_delete(&self.pool, &recorded_path, result.is_ok()).await?;
        result.map(|()| true)
    }

    fn remove_blocking(
        &self,
        path: &Path,
        repo: Option<PathBuf>,
        authority: DeleteAuthority,
    ) -> Result<(), WorktreeError> {
        if !self.is_within_base_dir(path) {
            return Err(WorktreeError::InvalidArgument(format!(
                "worktree path outside base dir: {}",
                path.display()
            )));
        }
        if !path.exists() {
            return Ok(());
        }
        match authority {
            DeleteAuthority::Automatic => check_removal_safety_blocking(path)?,
            DeleteAuthority::UserConfirmed => check_process_safety_blocking(path)?,
        }
        if authority == DeleteAuthority::Automatic {
            for entry in self.git.status(path)?.untracked {
                let entry = path.join(entry);
                if git::is_finder_metadata(&entry) {
                    discard_finder_metadata(&entry)?;
                }
            }
        }
        let repo = repo.ok_or(WorktreeError::UnknownWorktree)?;
        // Git owns registration metadata, including names with numeric
        // suffixes. Do not guess its metadata path from the directory name.
        let mut args = vec!["worktree", "remove"];
        if authority == DeleteAuthority::UserConfirmed {
            args.push("--force");
        }
        args.push(path_to_arg(path));
        git_output(&repo, &args, None)?;
        Ok(())
    }

    pub async fn check_removal_safety(&self, path: &Path) -> Result<(), WorktreeError> {
        let path = path.to_path_buf();
        blocking(move || check_removal_safety_blocking(&path)).await
    }

    pub async fn list_registered_worktrees(
        &self,
        repo_path: impl AsRef<Path>,
    ) -> Result<Vec<PathBuf>, WorktreeError> {
        let repo = repo_path.as_ref().to_path_buf();
        let git = self.git.clone();
        blocking(move || {
            Ok(git
                .live_worktree_paths(&repo)?
                .into_iter()
                .map(|p| normalized(&p))
                .collect())
        })
        .await
    }

    pub async fn cleanup_stale_worktrees<I, P>(
        &self,
        repo_path: impl AsRef<Path>,
        keep_paths: I,
    ) -> Result<Vec<PathBuf>, WorktreeError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let repo = repo_path.as_ref().to_path_buf();
        let paths: Vec<PathBuf> = keep_paths
            .into_iter()
            .map(|p| p.as_ref().to_path_buf())
            .collect();
        let keep: HashSet<PathBuf> =
            blocking(move || Ok(paths.iter().map(|p| normalized(p)).collect())).await?;
        let mut cleaned = Vec::new();
        for path in self.list_registered_worktrees(&repo).await? {
            if !keep.contains(&path) && self.cleanup_worktree(&path, Some(&repo)).await.is_ok() {
                cleaned.push(path);
            }
        }
        Ok(cleaned)
    }

    pub fn is_within_base_dir(&self, path: &Path) -> bool {
        let base = normalized(&self.base_dir);
        let candidate = normalized(path);
        candidate != base
            && candidate.starts_with(base)
            && !path
                .components()
                .any(|component| component == std::path::Component::ParentDir)
            && fs::symlink_metadata(path)
                .map(|meta| !meta.file_type().is_symlink())
                .unwrap_or_else(|error| error.kind() == io::ErrorKind::NotFound)
    }

    #[cfg(test)]
    async fn find_worktree_for_branch(
        &self,
        repo: &Path,
        branch: &str,
    ) -> Result<Option<PathBuf>, WorktreeError> {
        let repo = repo.to_path_buf();
        let branch = branch.to_string();
        let git = self.git.clone();
        blocking(move || Ok(git.worktree_for_branch(&repo, &branch))).await
    }
}

fn check_process_safety_blocking(path: &Path) -> Result<(), WorktreeError> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::new()
            .with_cwd(UpdateKind::Always)
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let root = normalized(path);
    let processes: Vec<String> = system
        .processes()
        .iter()
        .filter(|(pid, process)| {
            **pid != Pid::from_u32(std::process::id())
                && process.thread_kind().is_none()
                && (process
                    .cwd()
                    .is_some_and(|p| p.starts_with(path) || p.starts_with(&root))
                    || process
                        .exe()
                        .is_some_and(|p| p.starts_with(path) || p.starts_with(&root))
                    || process.cmd().iter().any(|arg| {
                        let arg = arg.to_string_lossy();
                        [path, root.as_path()].iter().any(|p| {
                            let text = p.to_string_lossy();
                            arg.match_indices(text.as_ref()).any(|(at, _)| {
                                arg[at + text.len()..].chars().next().is_none_or(|c| {
                                    matches!(c, '/' | '\"' | '\'' | ' ' | ':' | ',' | ';')
                                })
                            })
                        })
                    }))
        })
        .map(|(pid, process)| format!("{} ({})", process.name().to_string_lossy(), pid))
        .collect();
    if !processes.is_empty() {
        return Err(WorktreeError::ProcessesRunning { processes });
    }
    Ok(())
}

fn check_removal_safety_blocking(path: &Path) -> Result<(), WorktreeError> {
    check_process_safety_blocking(path)?;
    let git = GitService::new();
    let uncommitted = git.count_uncommitted_files(&[path.to_string_lossy().into_owned()])?;
    if uncommitted > 0 {
        return Err(WorktreeError::UncommittedChanges { files: uncommitted });
    }
    let ignored = git.ignored_files(path)?;
    if !ignored.is_empty() {
        return Err(WorktreeError::IgnoredFiles {
            files: ignored.len(),
            examples: ignored.into_iter().take(3).collect(),
        });
    }
    Ok(())
}

/// Remove only the disposable names the classifier accepted. A new user
/// file makes this fail; Git then also checks cleanliness without --force.
fn discard_finder_metadata(path: &Path) -> Result<(), WorktreeError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            discard_finder_metadata(&entry?.path())?;
        }
        fs::remove_dir(path)?;
    } else if path.file_name().is_some_and(|name| name == ".DS_Store") {
        fs::remove_file(path)?;
    } else {
        return Err(WorktreeError::ProtectedFiles);
    }
    Ok(())
}

fn normalized(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, WorktreeError> + Send + 'static,
) -> Result<T, WorktreeError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| WorktreeError::Join(err.to_string()))?
}

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("worktree contains {files} uncommitted changes")]
    UncommittedChanges { files: usize },
    #[error("worktree contains {files} ignored files")]
    IgnoredFiles { files: usize, examples: Vec<String> },
    #[error("processes are still using the worktree: {processes:?}")]
    ProcessesRunning { processes: Vec<String> },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("worktree owner does not match the recorded identity")]
    OwnershipMismatch,
    #[error("worktree is unknown to this database")]
    UnknownWorktree,
    #[error("worktree is still in use")]
    InUse,
    #[error("worktree contains uncommitted or ignored files, or needs repair")]
    ProtectedFiles,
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

async fn acquire_lock(path: &Path) -> OwnedMutexGuard<()> {
    let path = path.to_path_buf();
    let key = tokio::task::spawn_blocking(move || normalized(&path))
        .await
        .expect("path worker panicked");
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
    const OWNER: Uuid = Uuid::from_u128(1);

    #[test]
    fn slugify_handles_symbols() {
        assert_eq!(slugify_title("Hello World!!"), "hello-world");
        assert_eq!(slugify_title("  "), "task");
    }

    #[test]
    fn branch_name_uses_full_id() {
        let name = generate_attempt_branch_name(
            "Implement Feature",
            "123e4567-e89b-12d3-a456-426614174000",
        );
        assert_eq!(
            name,
            "ch/123e4567-e89b-12d3-a456-426614174000-implement-feature"
        );
    }

    #[test]
    fn resolve_path_uses_base_dir() {
        let base = PathBuf::from("/tmp/worktrees");
        let resolved = resolve_worktree_path(&base, "Fix bug", "abcd-1234");
        assert!(resolved.starts_with(&base));
    }

    #[test]
    fn identities_include_every_id_character() {
        let first = "00001234-0000-0000-0000-000000000001";
        let second = "00001234-0000-0000-0000-000000000002";
        assert_ne!(
            worktree_dir_name("same title", first),
            worktree_dir_name("same title", second)
        );
        assert_ne!(
            generate_attempt_branch_name("same title", first),
            generate_attempt_branch_name("same title", second)
        );
    }

    #[tokio::test]
    async fn cleanup_preserves_uncommitted_and_ignored_files() {
        for ignored in [false, true] {
            let (_temp, repo, manager) = repo_and_base().await;
            let handle = manager
                .ensure_worktree(
                    &repo,
                    EnsureOptions::new("ch/protected")
                        .with_owner(OWNER)
                        .create_branch(),
                )
                .await
                .unwrap();
            if ignored {
                fs::write(repo.join(".git/info/exclude"), "private.txt\n").unwrap();
            }
            fs::write(handle.path.join("private.txt"), "only copy\n").unwrap();
            assert!(manager
                .cleanup_worktree(&handle.path, Some(&repo))
                .await
                .is_err());
            assert_eq!(
                fs::read_to_string(handle.path.join("private.txt")).unwrap(),
                "only copy\n"
            );
        }
    }

    #[tokio::test]
    async fn confirmed_deletion_discards_dirty_files_only_for_its_exclusive_owner() {
        let (_temp, repo, manager) = repo_and_base().await;
        let tree = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/confirmed")
                    .with_owner(OWNER)
                    .create_branch(),
            )
            .await
            .unwrap()
            .path;
        fs::write(tree.join("private.txt"), "only copy").unwrap();
        assert!(manager.cleanup_worktree(&tree, Some(&repo)).await.is_err());
        assert!(!manager
            .cleanup_confirmed_worktree(&tree, &repo, Uuid::nil())
            .await
            .unwrap());
        assert!(tree.join("private.txt").exists());
        assert!(manager
            .cleanup_confirmed_worktree(&tree, &repo, OWNER)
            .await
            .unwrap());
        assert!(!tree.exists());
        assert!(!git_stdout(&repo, &["rev-parse", "refs/heads/ch/confirmed"]).is_empty());
    }

    #[tokio::test]
    async fn both_deletion_authorities_recheck_shared_live_owners() {
        let (_temp, repo, manager) = repo_and_base().await;
        let tree = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/shared-owner")
                    .with_owner(OWNER)
                    .create_branch(),
            )
            .await
            .unwrap()
            .path;
        let original = db::models::TaskRecord::get(&manager.pool, OWNER)
            .await
            .unwrap();
        let outsider = db::models::TaskRecord::new(original.project_id, "outsider", None);
        outsider.insert(&manager.pool).await.unwrap();
        assert!(matches!(
            manager
                .ensure_worktree(
                    &repo,
                    EnsureOptions::new("ch/shared-owner").with_owner(outsider.id)
                )
                .await,
            Err(WorktreeError::OwnershipMismatch)
        ));
        let visitor = db::models::TaskRecord::new(original.project_id, "visitor", None);
        visitor.insert(&manager.pool).await.unwrap();
        db::models::TaskRecord::update_worktree_state(
            &manager.pool,
            visitor.id,
            Some(tree.to_string_lossy().into_owned()),
            false,
            false,
        )
        .await
        .unwrap();
        assert!(matches!(
            manager
                .ensure_worktree(&repo, EnsureOptions::new("ch/shared-owner"))
                .await,
            Err(WorktreeError::OwnershipMismatch)
        ));
        assert!(manager.cleanup_worktree(&tree, Some(&repo)).await.is_err());
        assert!(!manager
            .cleanup_confirmed_worktree(&tree, &repo, OWNER)
            .await
            .unwrap());
        assert!(tree.join(".git").exists());
    }

    fn git(cwd: &Path, args: &[&str]) {
        let status = process::std_command("git")
            .current_dir(cwd)
            .args(args)
            .status()
            .expect("git should be available");
        assert!(status.success(), "git {args:?} failed in {cwd:?}");
    }

    async fn repo_and_base() -> (tempfile::TempDir, PathBuf, WorktreeManager) {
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
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("../db/migrations").run(&pool).await.unwrap();
        let project =
            db::models::ProjectRecord::ensure_with_name_hint(&pool, &repo.to_string_lossy(), None)
                .await
                .unwrap()
                .project;
        let mut task = db::models::TaskRecord::new(project.id, "owner", None);
        task.id = OWNER;
        task.status = db::types::TaskStatus::Completed;
        task.insert(&pool).await.unwrap();
        let manager = WorktreeManager::new(Some(base), pool);
        (temp, repo, manager)
    }

    /// A relative base (an empty `TMPDIR` makes the default one
    /// `chro/worktrees`) would be resolved against the repository by git and
    /// against the server's working directory by everything else: the
    /// worktree lands inside the repository and the next step fails with
    /// "No such file or directory". Refuse before touching the repository.
    #[tokio::test]
    async fn relative_base_is_refused_before_touching_the_repository() {
        let (_temp, repo, _manager) = repo_and_base().await;
        let manager = WorktreeManager {
            git: GitService::new(),
            base_dir: Arc::new(PathBuf::from("chro/worktrees")),
            pool: _manager.pool.clone(),
        };

        let error = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/rel")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
    async fn residue_without_a_git_file_is_preserved() {
        let (_temp, repo, manager) = repo_and_base().await;
        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/residue")
                    .with_owner(OWNER)
                    .create_branch(),
            )
            .await
            .unwrap();
        fs::remove_file(handle.path.join(".git")).unwrap();
        fs::write(handle.path.join("private.txt"), "only copy").unwrap();
        assert!(matches!(
            manager
                .ensure_worktree(&repo, EnsureOptions::new("ch/residue").with_owner(OWNER))
                .await,
            Err(WorktreeError::ProtectedFiles)
        ));
        assert_eq!(
            fs::read_to_string(handle.path.join("private.txt")).unwrap(),
            "only copy"
        );
    }

    #[tokio::test]
    async fn deleted_checkout_does_not_keep_its_branch_reserved() {
        let (_temp, repo, manager) = repo_and_base().await;
        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/gone")
                    .with_owner(OWNER)
                    .create_branch(),
            )
            .await
            .expect("first provision");
        fs::remove_dir_all(&handle.path).unwrap();

        let rebuilt = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/gone").with_owner(OWNER))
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
        let (_temp, repo, manager) = repo_and_base().await;
        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/cleanup")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/guarded")
                    .with_owner(OWNER)
                    .create_branch(),
            )
            .await
            .expect("provision");

        let removed = manager
            .cleanup_worktree_if(&handle.path, Some(&repo), || async { false })
            .await
            .expect("guarded cleanup");
        assert!(!removed);
        assert!(manager.git.is_repository(&handle.path));

        sqlx::query("UPDATE task_records SET archived_at = datetime('now') WHERE id = ?")
            .bind(OWNER)
            .execute(&manager.pool)
            .await
            .unwrap();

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
        let (_tmp, repo, manager) = repo_and_base().await;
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
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/shape")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
        let payload: Vec<u8> = (0..4 * 1024 * 1024u32)
            .map(|i| (i * 7 % 251) as u8)
            .collect();
        fs::write(repo.join("capture.png"), &payload).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "capture"]);

        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/shared")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
        fs::write(repo.join("staged.txt"), "committed\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "files"]);
        // Same length as the committed text, so only the content differs.
        fs::write(repo.join("README.md"), "HELLO\n").unwrap();
        fs::write(repo.join("staged.txt"), "in index\n").unwrap();
        git(&repo, &["add", "staged.txt"]);

        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/isolated")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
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

        Worktree::register_use(
            &manager.pool,
            &manager.base_dir().join("ch/ahead").to_string_lossy(),
            &repo.to_string_lossy(),
            "ch/ahead",
            OWNER,
            true,
        )
        .await
        .unwrap();
        Worktree::finish_create(
            &manager.pool,
            &manager.base_dir().join("ch/ahead").to_string_lossy(),
        )
        .await
        .unwrap();
        let handle = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/ahead").with_owner(OWNER))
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
        let (_tmp, repo, manager) = repo_and_base().await;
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
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/filtered")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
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

        Worktree::register_use(
            &manager.pool,
            &manager.base_dir().join("ch/strict").to_string_lossy(),
            &repo.to_string_lossy(),
            "ch/strict",
            OWNER,
            true,
        )
        .await
        .unwrap();
        Worktree::finish_create(
            &manager.pool,
            &manager.base_dir().join("ch/strict").to_string_lossy(),
        )
        .await
        .unwrap();
        let failed = manager
            .ensure_worktree(&repo, EnsureOptions::new("ch/strict").with_owner(OWNER))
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
            .ensure_worktree(&repo, EnsureOptions::new("ch/strict").with_owner(OWNER))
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
        let (_tmp, repo, manager) = repo_and_base().await;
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
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/gitlink")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
        let (_tmp, repo, manager) = repo_and_base().await;
        let hook = repo.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho \"$1 $2 $3\" > hook-args.txt\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let head = git_stdout(&repo, &["rev-parse", "HEAD"]);

        let handle = manager
            .ensure_worktree(
                &repo,
                EnsureOptions::new("ch/hooked")
                    .with_owner(OWNER)
                    .create_branch(),
            )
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
