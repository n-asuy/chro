//! A checkout's working state as git objects, so it can travel between this
//! computer and a cloud machine and come back exactly as it was.
//!
//! The state is one commit W whose tree is the working tree (tracked and
//! untracked files, ignored files left out) and whose parents are HEAD and a
//! commit I whose tree is the index. Restoring W reproduces what `git status`
//! showed: the commits, what was staged, what was not, and what was untracked.
//! The same state always gives the same W, so equal states compare by id.
use super::git::{git, git_env, git_output};
use anyhow::{bail, Context, Result};
use std::path::Path;

/// Fixed identity and time: the id of W depends on the state alone.
const IDENTITY: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "chro"),
    ("GIT_AUTHOR_EMAIL", "chro@localhost"),
    ("GIT_AUTHOR_DATE", "@0 +0000"),
    ("GIT_COMMITTER_NAME", "chro"),
    ("GIT_COMMITTER_EMAIL", "chro@localhost"),
    ("GIT_COMMITTER_DATE", "@0 +0000"),
];

/// The three parts of a working state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts {
    pub head: String,
    pub index_tree: String,
    pub work_tree: String,
}

/// The working state `repo` is in now, without changing its index.
pub async fn current(repo: &Path) -> Result<Parts> {
    let head = git(repo, &["rev-parse", "--verify", "HEAD^{commit}"])
        .await
        .context("The checkout has no commit yet")?;
    let index_tree = git(repo, &["write-tree"])
        .await
        .context("The checkout has unresolved conflicts")?;
    // `git add -A` into a copy of the index reads the working tree the way
    // git does (ignore rules, filters, file modes) and leaves the real one alone.
    let index = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .await?;
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("index");
    if Path::new(&index).exists() {
        tokio::fs::copy(&index, &copy).await?;
        // Git re-reads files whose entries are not older than the index file
        // and trusts the stat of the rest. A copy stamped now would make every
        // entry look older, so a same-size edit made as recently as the index
        // would be missed. Linux copies take a fresh timestamp; keep the
        // original's.
        let modified = tokio::fs::metadata(&index).await?.modified()?;
        std::fs::File::options()
            .write(true)
            .open(&copy)?
            .set_modified(modified)?;
    }
    let copy = copy.to_str().context("Invalid scratch index path")?;
    let env = [("GIT_INDEX_FILE", copy)];
    git_env(repo, &["add", "-A", "--", "."], &env).await?;
    let work_tree = git_env(repo, &["write-tree"], &env).await?;
    Ok(Parts {
        head,
        index_tree,
        work_tree,
    })
}

/// Records the working state of `repo` and returns the id of W.
pub async fn capture(repo: &Path) -> Result<String> {
    commit(repo, &current(repo).await?).await
}

async fn commit(repo: &Path, parts: &Parts) -> Result<String> {
    let index = git_env(
        repo,
        &[
            "commit-tree",
            &parts.index_tree,
            "-p",
            &parts.head,
            "-m",
            "chro index",
        ],
        &IDENTITY,
    )
    .await?;
    git_env(
        repo,
        &[
            "commit-tree",
            &parts.work_tree,
            "-p",
            &parts.head,
            "-p",
            &index,
            "-m",
            "chro working state",
        ],
        &IDENTITY,
    )
    .await
}

/// The parts of the state W stands for.
pub async fn parts(repo: &Path, state: &str) -> Result<Parts> {
    let head = git(
        repo,
        &["rev-parse", "--verify", &format!("{state}^1^{{commit}}")],
    )
    .await?;
    let index_tree = git(
        repo,
        &["rev-parse", "--verify", &format!("{state}^2^{{tree}}")],
    )
    .await
    .context("Not a working state: it has no index commit")?;
    let work_tree = git(
        repo,
        &["rev-parse", "--verify", &format!("{state}^{{tree}}")],
    )
    .await?;
    Ok(Parts {
        head,
        index_tree,
        work_tree,
    })
}

/// Whether `repo` is still in the state W.
pub async fn matches(repo: &Path, state: &str) -> Result<bool> {
    Ok(current(repo).await? == parts(repo, state).await?)
}

/// Puts `repo` into the state W: HEAD (and the branch it is on, if any) at
/// W's commit, the index as staged then, the working tree as it was. Whatever
/// the checkout held before is replaced, so callers check first that nothing
/// in it is lost.
pub async fn restore(repo: &Path, state: &str) -> Result<()> {
    let target = parts(repo, state).await?;
    // Starting from an index that lists every file in the working tree lets
    // the next step remove the ones the target does not have, untracked
    // ones included. A repository without a commit has nothing to remove.
    if has_head(repo).await? {
        let now = current(repo).await?;
        git(repo, &["read-tree", "--reset", &now.work_tree]).await?;
    } else {
        git(repo, &["read-tree", "--empty"]).await?;
    }
    // Materialize cloud blobs without host-specific LF expansion. Keep
    // normal clean filters on capture and honor explicit eol attributes.
    // LFS content comes from objects already here (see `lfs::smudge`), never
    // from a download that could fail the whole restore.
    git_env(
        repo,
        &[
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.eol=lf",
            "read-tree",
            "-u",
            "--reset",
            &target.work_tree,
        ],
        &[("GIT_LFS_SKIP_SMUDGE", "1")],
    )
    .await?;
    let smudged = super::lfs::smudge(repo, &target.work_tree).await?;
    git(
        repo,
        &[
            "update-ref",
            "-m",
            "chro: restore working state",
            "HEAD",
            &target.head,
        ],
    )
    .await?;
    git(repo, &["read-tree", "--reset", &target.index_tree]).await?;
    // The index recorded LFS files as the pointers first written; they hold
    // their content now, and git keeps reporting them changed until they are
    // added again. Adding is safe only where the index already holds what
    // the file cleans to; elsewhere the file is changed on purpose.
    if !smudged.is_empty() {
        let mut args = vec![
            "diff-tree",
            "-r",
            "--name-only",
            "-z",
            &target.index_tree,
            &target.work_tree,
            "--",
        ];
        args.extend(smudged.iter().map(String::as_str));
        let differing = git(repo, &args).await?;
        let differing: std::collections::HashSet<&str> = differing.split('\0').collect();
        let same: Vec<&str> = smudged
            .iter()
            .map(String::as_str)
            .filter(|path| !differing.contains(path))
            .collect();
        if !same.is_empty() {
            let mut add = vec!["add", "--"];
            add.extend(same);
            git(repo, &add).await?;
        }
    }
    Ok(())
}

async fn has_head(repo: &Path) -> Result<bool> {
    let output = git_output(repo, &["rev-parse", "--verify", "-q", "HEAD^{commit}"], &[]).await?;
    Ok(output.status.success())
}

/// The result of merging two states that both started from `base`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merge {
    /// Paths both sides changed differently; their files carry conflict markers.
    pub conflicts: Vec<String>,
}

/// Brings `theirs` into `repo`, whose state started from `base` as `theirs`
/// did. The working tree becomes the three-way merge of the two working trees.
/// HEAD becomes a merge commit when both sides committed and their commits
/// merge cleanly; when only one side committed, HEAD takes its commits.
/// Otherwise HEAD stays and the other side's commits arrive as changes in the
/// working tree. Everything is left unstaged except what HEAD already holds.
pub async fn merge(repo: &Path, base: &str, theirs: &str) -> Result<Merge> {
    let ours = capture(repo).await?;
    let (base_parts, ours_parts, theirs_parts) = (
        parts(repo, base).await?,
        parts(repo, &ours).await?,
        parts(repo, theirs).await?,
    );
    let (tree, conflicts) = merge_trees(repo, base, &ours, theirs).await?;
    let head = if ours_parts.head == base_parts.head {
        theirs_parts.head.clone()
    } else if theirs_parts.head == base_parts.head {
        ours_parts.head.clone()
    } else {
        let commits =
            merge_trees(repo, &base_parts.head, &ours_parts.head, &theirs_parts.head).await?;
        if commits.1.is_empty() {
            git_env(
                repo,
                &[
                    "commit-tree",
                    &commits.0,
                    "-p",
                    &ours_parts.head,
                    "-p",
                    &theirs_parts.head,
                    "-m",
                    "Merge the cloud turn",
                ],
                &[],
            )
            .await?
        } else {
            ours_parts.head.clone()
        }
    };
    let head_tree = git(
        repo,
        &["rev-parse", "--verify", &format!("{head}^{{tree}}")],
    )
    .await?;
    let merged = commit(
        repo,
        &Parts {
            head,
            index_tree: head_tree,
            work_tree: tree,
        },
    )
    .await?;
    restore(repo, &merged).await?;
    Ok(Merge { conflicts })
}

/// Three-way merge of the trees of three commits. Conflicting files keep both
/// sides between markers; their paths come back alongside the merged tree.
async fn merge_trees(
    repo: &Path,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<(String, Vec<String>)> {
    let base_arg = format!("--merge-base={base}");
    let output = git_output(
        repo,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &base_arg,
            ours,
            theirs,
        ],
        &[],
    )
    .await?;
    let clean = match output.status.code() {
        Some(0) => true,
        Some(1) => false,
        _ => bail!(
            "git merge-tree: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut fields = stdout.split('\0').filter(|field| !field.is_empty());
    let tree = fields
        .next()
        .context("git merge-tree printed no tree")?
        .to_string();
    let mut conflicts: Vec<String> = if clean {
        Vec::new()
    } else {
        fields.map(str::to_string).collect()
    };
    conflicts.dedup();
    Ok((tree, conflicts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    async fn repo(dir: &Path) -> PathBuf {
        let path = dir.join("repo");
        tokio::fs::create_dir_all(&path).await.unwrap();
        git(&path, &["init", "-q", "-b", "main"]).await.unwrap();
        git(&path, &["config", "user.name", "Test"]).await.unwrap();
        git(&path, &["config", "user.email", "test@example.test"])
            .await
            .unwrap();
        write(&path, ".gitignore", "ignored.txt\n").await;
        write(&path, "kept.txt", "kept\n").await;
        write(&path, "staged.txt", "before\n").await;
        write(&path, "changed.txt", "before\n").await;
        write(&path, "deleted.txt", "doomed\n").await;
        write(&path, "renamed.txt", "moves\n").await;
        git(&path, &["add", "-A"]).await.unwrap();
        git(&path, &["commit", "-q", "-m", "base"]).await.unwrap();
        path
    }

    /// An edit that keeps the size and lands in the same timestamp as the
    /// index entry is only told apart by content. Git does that for entries
    /// not older than the index file, so the copy capture reads must keep the
    /// index's timestamp. `checkStat=minimal` (size and whole-second mtime
    /// only) makes the collision certain instead of depending on the clock.
    #[tokio::test]
    async fn an_edit_as_recent_as_the_index_is_captured() {
        let temp = tempfile::tempdir().unwrap();
        let repo = repo(temp.path()).await;
        git(&repo, &["config", "core.checkStat", "minimal"])
            .await
            .unwrap();
        let file = repo.join("kept.txt");
        let stamp = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        let touch = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        };
        // An entry recorded long after the file's timestamp is trusted by stat
        // (git writes racy entries with no size, which would hide the case).
        touch(&file);
        git(&repo, &["update-index", "--refresh"]).await.unwrap();
        std::fs::write(&file, "edit\n").unwrap();
        touch(&file);
        // The index is as old as the entry: git treats the entry as racy.
        touch(&repo.join(".git/index"));
        let state = capture(&repo).await.unwrap();
        let work_tree = parts(&repo, &state).await.unwrap().work_tree;
        let captured = git(&repo, &["cat-file", "-p", &format!("{work_tree}:kept.txt")])
            .await
            .unwrap();
        assert_eq!(captured.trim(), "edit");
    }

    async fn write(repo: &Path, name: &str, content: &str) {
        let path = repo.join(name);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(path, content).await.unwrap();
    }

    async fn status(repo: &Path) -> String {
        git(
            repo,
            &[
                "status",
                "--porcelain=v2",
                "--untracked-files=all",
                "--branch",
            ],
        )
        .await
        .unwrap()
    }

    /// Staged, unstaged, deleted, renamed (staged), untracked and ignored.
    async fn dirty(repo: &Path) {
        write(repo, "staged.txt", "after\n").await;
        git(repo, &["add", "staged.txt"]).await.unwrap();
        write(repo, "staged.txt", "after, then more\n").await;
        write(repo, "changed.txt", "after\n").await;
        tokio::fs::remove_file(repo.join("deleted.txt"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(repo.join("moved")).await.unwrap();
        git(repo, &["mv", "renamed.txt", "moved/renamed.txt"])
            .await
            .unwrap();
        write(repo, "new/untracked.txt", "fresh\n").await;
        write(repo, "ignored.txt", "secret\n").await;
    }

    #[tokio::test]
    async fn a_dirty_checkout_is_reproduced_exactly_in_a_fresh_clone() {
        let temp = tempfile::tempdir().unwrap();
        let source = repo(temp.path()).await;
        dirty(&source).await;
        let before = status(&source).await;
        let state = capture(&source).await.unwrap();
        assert_eq!(status(&source).await, before, "capturing changes nothing");

        git(&source, &["update-ref", "refs/chro/state", &state])
            .await
            .unwrap();
        // A repository with no commit at all, as a new cloud machine has.
        let clone = temp.path().join("clone");
        tokio::fs::create_dir_all(&clone).await.unwrap();
        git(&clone, &["init", "-q", "-b", "main"]).await.unwrap();
        git(
            &clone,
            &[
                "fetch",
                "-q",
                source.to_str().unwrap(),
                "refs/chro/state:refs/chro/state",
            ],
        )
        .await
        .unwrap();
        restore(&clone, &state).await.unwrap();

        let normalize = |s: String| {
            s.lines()
                .filter(|l| !l.starts_with("# branch."))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(normalize(status(&clone).await), normalize(before));
        assert!(
            !clone.join("ignored.txt").exists(),
            "ignored files never travel"
        );
        assert_eq!(
            tokio::fs::read_to_string(clone.join("staged.txt"))
                .await
                .unwrap(),
            "after, then more\n"
        );
        assert!(matches(&clone, &state).await.unwrap());
    }

    #[tokio::test]
    async fn the_same_state_has_the_same_id_and_any_change_breaks_the_match() {
        let temp = tempfile::tempdir().unwrap();
        let source = repo(temp.path()).await;
        dirty(&source).await;
        let state = capture(&source).await.unwrap();
        assert_eq!(capture(&source).await.unwrap(), state);
        assert!(matches(&source, &state).await.unwrap());

        write(&source, "new/untracked.txt", "edited\n").await;
        assert!(!matches(&source, &state).await.unwrap());
        write(&source, "new/untracked.txt", "fresh\n").await;
        git(&source, &["add", "changed.txt"]).await.unwrap();
        assert!(
            !matches(&source, &state).await.unwrap(),
            "staging is part of the state"
        );
    }

    #[tokio::test]
    async fn restoring_follows_the_branch_and_removes_files_the_state_lacks() {
        let temp = tempfile::tempdir().unwrap();
        let source = repo(temp.path()).await;
        let start = capture(&source).await.unwrap();
        write(&source, "agent.txt", "made by the agent\n").await;
        git(&source, &["add", "agent.txt"]).await.unwrap();
        git(&source, &["commit", "-q", "-m", "agent"])
            .await
            .unwrap();
        write(&source, "draft.txt", "left uncommitted\n").await;
        let result = capture(&source).await.unwrap();

        restore(&source, &start).await.unwrap();
        assert!(!source.join("agent.txt").exists());
        assert!(
            !source.join("draft.txt").exists(),
            "untracked files of the old state go too"
        );
        assert_eq!(
            git(&source, &["symbolic-ref", "--short", "HEAD"])
                .await
                .unwrap(),
            "main",
            "the branch stays checked out"
        );

        restore(&source, &result).await.unwrap();
        assert!(matches(&source, &result).await.unwrap());
        assert_eq!(
            git(&source, &["log", "-1", "--format=%s", "main"])
                .await
                .unwrap(),
            "agent"
        );
    }

    #[tokio::test]
    async fn edits_on_both_sides_merge_and_overlapping_ones_are_reported() {
        let temp = tempfile::tempdir().unwrap();
        let local = repo(temp.path()).await;
        let base = capture(&local).await.unwrap();

        // The cloud side commits one change and leaves another uncommitted.
        write(&local, "changed.txt", "cloud\n").await;
        git(&local, &["commit", "-q", "-am", "cloud work"])
            .await
            .unwrap();
        write(&local, "cloud.txt", "cloud draft\n").await;
        let theirs = capture(&local).await.unwrap();

        // Meanwhile this side edited other files and one of the same.
        restore(&local, &base).await.unwrap();
        write(&local, "kept.txt", "local\n").await;
        write(&local, "staged.txt", "local\n").await;
        let merged = merge(&local, &base, &theirs).await.unwrap();
        assert!(merged.conflicts.is_empty());
        assert_eq!(
            git(&local, &["log", "-1", "--format=%s"]).await.unwrap(),
            "cloud work",
            "only the cloud committed, so HEAD takes its commit"
        );
        assert_eq!(
            tokio::fs::read_to_string(local.join("kept.txt"))
                .await
                .unwrap(),
            "local\n"
        );
        assert_eq!(
            tokio::fs::read_to_string(local.join("changed.txt"))
                .await
                .unwrap(),
            "cloud\n"
        );
        assert_eq!(
            tokio::fs::read_to_string(local.join("cloud.txt"))
                .await
                .unwrap(),
            "cloud draft\n"
        );

        restore(&local, &base).await.unwrap();
        write(&local, "changed.txt", "local\n").await;
        let merged = merge(&local, &base, &theirs).await.unwrap();
        assert_eq!(merged.conflicts, vec!["changed.txt".to_string()]);
        let text = tokio::fs::read_to_string(local.join("changed.txt"))
            .await
            .unwrap();
        assert!(text.contains("<<<<<<<") && text.contains("local") && text.contains("cloud"));
    }

    #[tokio::test]
    async fn commits_on_both_sides_become_a_merge_commit() {
        let temp = tempfile::tempdir().unwrap();
        let local = repo(temp.path()).await;
        let base = capture(&local).await.unwrap();
        write(&local, "changed.txt", "cloud\n").await;
        git(&local, &["commit", "-q", "-am", "cloud work"])
            .await
            .unwrap();
        let theirs = capture(&local).await.unwrap();
        restore(&local, &base).await.unwrap();
        write(&local, "kept.txt", "local\n").await;
        git(&local, &["commit", "-q", "-am", "local work"])
            .await
            .unwrap();

        let merged = merge(&local, &base, &theirs).await.unwrap();
        assert!(merged.conflicts.is_empty());
        let parents = git(&local, &["log", "-1", "--format=%P"]).await.unwrap();
        assert_eq!(parents.split(' ').count(), 2);
        assert_eq!(
            status(&local)
                .await
                .lines()
                .filter(|l| !l.starts_with('#'))
                .count(),
            0
        );
    }
}

#[cfg(test)]
mod lfs_tests {
    use super::*;

    /// A restored LFS file has its content and reads as unchanged: the
    /// index knows the file as written, not the pointer it replaced.
    #[tokio::test]
    async fn a_restored_lfs_file_is_clean() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        tokio::fs::create_dir_all(&repo).await.unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.test"],
            &["lfs", "install", "--local", "--skip-repo"],
        ] {
            git(&repo, args).await.unwrap();
        }
        tokio::fs::write(repo.join(".gitattributes"), "*.bin filter=lfs -text\n")
            .await
            .unwrap();
        tokio::fs::write(repo.join("a.txt"), "a\n").await.unwrap();
        git(&repo, &["add", "-A"]).await.unwrap();
        git(&repo, &["commit", "-q", "-m", "base"]).await.unwrap();
        let start = capture(&repo).await.unwrap();
        tokio::fs::write(repo.join("out.bin"), "agent binary")
            .await
            .unwrap();
        git(&repo, &["add", "-A"]).await.unwrap();
        git(&repo, &["commit", "-q", "-m", "binary"]).await.unwrap();
        let end = capture(&repo).await.unwrap();

        restore(&repo, &start).await.unwrap();
        assert!(!repo.join("out.bin").exists());
        restore(&repo, &end).await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(repo.join("out.bin"))
                .await
                .unwrap(),
            "agent binary"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).await.unwrap(), "");
        assert!(matches(&repo, &end).await.unwrap());

        // An unstaged change to an LFS file comes back unstaged.
        tokio::fs::write(repo.join("out.bin"), "edited binary")
            .await
            .unwrap();
        let edited = capture(&repo).await.unwrap();
        restore(&repo, &start).await.unwrap();
        restore(&repo, &edited).await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(repo.join("out.bin"))
                .await
                .unwrap(),
            "edited binary"
        );
        assert_eq!(
            git(&repo, &["status", "--porcelain"]).await.unwrap(),
            "M out.bin"
        );
        assert!(matches(&repo, &edited).await.unwrap());
    }
}
