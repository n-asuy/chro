//! Writing a new worktree's files.
//!
//! `git worktree add` writes every tracked file again, so each session's
//! worktree costs as much disk as the whole checkout (gigabytes for a repo
//! that tracks screenshots). Most of those files already sit in the source
//! checkout with exactly the content the branch needs. Here the worktree is
//! registered without a checkout, those files are cloned from the source
//! (sharing storage until either side writes), and git writes the rest.
//!
//! Git stays the authority on content: after seeding, it hashes every file
//! against the branch's index and rewrites any that do not match. A seed can
//! save writes but cannot change what ends up checked out.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{
    clone::{self, CloneError},
    git_output as git, WorktreeError,
};

/// Register `worktree_path` for `branch` and fill it with the branch's files,
/// as `git worktree add <path> <branch>` does before its hook. On failure the
/// worktree may be registered and partly written; the caller removes it.
pub(crate) async fn add_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch: &str,
) -> Result<(), WorktreeError> {
    let repo = repo_path.to_path_buf();
    let worktree = worktree_path.to_path_buf();
    let branch = branch.to_string();
    tokio::task::spawn_blocking(move || add_worktree_blocking(&repo, &worktree, &branch))
        .await
        .map_err(|err| WorktreeError::Join(err.to_string()))?
}

/// Run the post-checkout hook `git worktree add` runs after a checkout and
/// `--no-checkout` skips: a null old head, the new head and the branch flag.
pub(crate) async fn run_post_checkout_hook(worktree_path: &Path) -> Result<(), WorktreeError> {
    let worktree = worktree_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let head = String::from_utf8_lossy(&git(&worktree, &["rev-parse", "HEAD"], None)?)
            .trim()
            .to_string();
        let null = "0".repeat(head.len());
        let args = ["hook", "run", "--ignore-missing", "post-checkout", "--"];
        let args = args.into_iter().chain([null.as_str(), head.as_str(), "1"]);
        git(&worktree, &args.collect::<Vec<_>>(), None).map(|_| ())
    })
    .await
    .map_err(|err| WorktreeError::Join(err.to_string()))?
}

fn add_worktree_blocking(repo: &Path, worktree: &Path, branch: &str) -> Result<(), WorktreeError> {
    let worktree_arg = worktree
        .to_str()
        .ok_or_else(|| WorktreeError::InvalidArgument("worktree path is not UTF-8".into()))?;
    git(
        repo,
        &["worktree", "add", "--no-checkout", worktree_arg, branch],
        None,
    )?;
    // The index git would have written, without touching the (empty) tree.
    git(worktree, &["reset", "--quiet"], None)?;

    let seeded = seed_from_source(repo, worktree);

    // Hash what the seed put down; anything missing or different is rewritten
    // by git, through the same filters a checkout uses. `--refresh` reports
    // files needing an update through its exit status, which is expected here.
    let _ = git(worktree, &["update-index", "-q", "--refresh"], None);
    let stale = git(worktree, &["diff-files", "--name-only", "-z"], None)?;
    if !stale.is_empty() {
        git(
            worktree,
            &["checkout-index", "--force", "-z", "--stdin"],
            Some(&stale),
        )?;
    }
    let written = stale
        .split(|byte| *byte == 0)
        .filter(|p| !p.is_empty())
        .count();
    tracing::info!(
        worktree = %worktree.display(),
        seeded,
        written,
        "worktree checked out"
    );

    Ok(())
}

/// Clone into `worktree` every regular file whose content in the source
/// checkout's index is the one the worktree's index wants. Returns how many
/// were cloned. Best effort: a file not cloned is simply written by git.
fn seed_from_source(repo: &Path, worktree: &Path) -> usize {
    let (Ok(wanted), Ok(source)) = (
        git(worktree, &["ls-files", "--stage", "-z"], None),
        git(repo, &["ls-files", "--stage", "-z"], None),
    ) else {
        return 0;
    };
    let source: std::collections::HashSet<&[u8]> = index_entries(&source)
        .filter(|entry| entry.is_regular_file())
        .map(|entry| entry.record)
        .collect();

    let mut seeded = 0;
    for entry in index_entries(&wanted).filter(|entry| entry.is_regular_file()) {
        // Same mode, object id, stage and path: the source holds this content.
        if !source.contains(entry.record) {
            continue;
        }
        let relative = path_from_bytes(entry.path);
        let target = worktree.join(&relative);
        if let Some(parent) = target.parent() {
            if fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        match clone::clone_file(&repo.join(&relative), &target) {
            Ok(()) => seeded += 1,
            Err(CloneError::Unsupported) => break,
            Err(CloneError::Failed(error)) => {
                tracing::debug!(path = %relative.display(), %error, "not cloned; git writes it");
            }
        }
    }
    seeded
}

/// One `ls-files --stage -z` record: `<mode> <oid> <stage>\t<path>`.
struct IndexEntry<'a> {
    record: &'a [u8],
    mode: &'a [u8],
    path: &'a [u8],
}

impl IndexEntry<'_> {
    fn is_regular_file(&self) -> bool {
        self.mode == b"100644" || self.mode == b"100755"
    }
}

fn index_entries(listing: &[u8]) -> impl Iterator<Item = IndexEntry<'_>> {
    listing.split(|byte| *byte == 0).filter_map(|record| {
        let tab = record.iter().position(|byte| *byte == b'\t')?;
        let (meta, path) = (&record[..tab], &record[tab + 1..]);
        let mode = meta.split(|byte| *byte == b' ').next()?;
        Some(IndexEntry { record, mode, path })
    })
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    // Git records paths as UTF-8 on platforms without byte paths.
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}
