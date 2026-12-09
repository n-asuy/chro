//! A checkout's working state including the repositories nested in it.
//!
//! A gitlink (a submodule, or a repository simply cloned inside another and
//! committed as a gitlink) records only a commit id; its files live in the
//! nested repository. Each nested repository that is checked out travels as
//! a working state of its own (see `workstate`), keyed by its path from the
//! top. Restoring puts the top back first and then each nested repository,
//! creating it when the other side has none yet.
use super::git::{git, git_output};
use super::workstate;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The working state of one repository in a checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoState {
    /// The repository's path from the top, `""` for the top itself.
    pub path: String,
    /// Its working state commit (see `workstate`).
    pub commit: String,
}

fn join(root: &Path, path: &str) -> PathBuf {
    if path.is_empty() {
        root.to_path_buf()
    } else {
        root.join(path)
    }
}

fn nest(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_string()
    } else {
        format!("{parent}/{child}")
    }
}

/// Paths of the gitlinks in `tree` of the repository at `repo`.
async fn gitlinks(repo: &Path, tree: &str) -> Result<Vec<String>> {
    let output = git(repo, &["ls-tree", "-r", "-z", "--full-tree", tree]).await?;
    Ok(output
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            meta.starts_with("160000 commit ").then(|| path.to_string())
        })
        .collect())
}

/// Whether a nested repository is checked out at `dir`.
fn checked_out(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// Records the working state of the checkout at `root` and of every nested
/// repository checked out in it, the top first.
pub async fn capture(root: &Path) -> Result<Vec<RepoState>> {
    let mut states = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(path) = pending.pop() {
        let dir = join(root, &path);
        let commit = workstate::capture(&dir)
            .await
            .with_context(|| format!("Could not record the state of {}", display(&path)))?;
        for link in gitlinks(&dir, &commit).await? {
            let nested = nest(&path, &link);
            if checked_out(&join(root, &nested)) {
                pending.push(nested);
            }
        }
        states.push(RepoState { path, commit });
    }
    states.sort_by(|a, b| {
        depth(&a.path)
            .cmp(&depth(&b.path))
            .then(a.path.cmp(&b.path))
    });
    Ok(states)
}

fn depth(path: &str) -> usize {
    if path.is_empty() {
        0
    } else {
        path.split('/').count()
    }
}

fn display(path: &str) -> &str {
    if path.is_empty() {
        "the checkout"
    } else {
        path
    }
}

/// Whether the checkout at `root` is still in `states`, nested repositories
/// included.
pub async fn matches(root: &Path, states: &[RepoState]) -> Result<bool> {
    let now = capture(root).await?;
    if now.len() != states.len() {
        return Ok(false);
    }
    for (state, current) in states.iter().zip(&now) {
        if state.path != current.path {
            return Ok(false);
        }
        // Equal states have equal commits (see `workstate`); compare the parts
        // anyway, since each side may have written a different but equal commit.
        let dir = join(root, &state.path);
        if state.commit != current.commit
            && workstate::parts(&dir, &state.commit).await?
                != workstate::parts(&dir, &current.commit).await?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Makes `dir` a repository for a nested state, when the other side had one
/// there and this side has none. It borrows the objects of the top repository
/// at `root`, which is where transfers land.
async fn create_nested_repository(root: &Path, dir: &Path) -> Result<()> {
    tokio::fs::create_dir_all(dir).await?;
    git(dir, &["init", "-q"]).await?;
    for (key, value) in [("user.name", "Chro"), ("user.email", "agent@localhost")] {
        git(dir, &["config", key, value]).await?;
    }
    let objects = git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    )
    .await?;
    let alternates = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects/info/alternates",
        ],
    )
    .await?;
    tokio::fs::write(alternates, format!("{objects}\n")).await?;
    // LFS objects arrive in the top's storage too.
    let storage = super::lfs::storage(root).await?;
    git(dir, &["config", "lfs.storage", &storage.to_string_lossy()]).await?;
    super::lfs::enable(dir).await?;
    Ok(())
}

async fn common_dir(repo: &Path) -> Result<String> {
    git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
}

/// Makes a nested state's objects available in its own repository: a
/// repository chro made borrows them from the top; a person's own nested
/// repository fetches them from the top's `namespace`, keeping its storage
/// to itself.
async fn take_objects(root: &Path, dir: &Path, namespace: &str, state: &RepoState) -> Result<()> {
    if !checked_out(dir) {
        return create_nested_repository(root, dir).await;
    }
    let present = git_output(
        dir,
        &["cat-file", "-e", &format!("{}^{{commit}}", state.commit)],
        &[],
    )
    .await?;
    if present.status.success() {
        return Ok(());
    }
    let reference = nested_ref(namespace, &state.path);
    let top = common_dir(root).await?;
    git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            &top,
            &format!("+{reference}:{reference}"),
        ],
    )
    .await
    .with_context(|| format!("Could not bring {} into its repository", state.path))?;
    Ok(())
}

/// Puts the checkout at `root` into `states`, the top first. Objects of nested
/// states are taken from the top repository's `namespace` (see `gather`).
pub async fn restore(root: &Path, states: &[RepoState], namespace: &str) -> Result<()> {
    for state in states {
        let dir = join(root, &state.path);
        if !state.path.is_empty() {
            take_objects(root, &dir, namespace, state).await?;
        }
        workstate::restore(&dir, &state.commit)
            .await
            .with_context(|| format!("Could not restore {}", display(&state.path)))?;
    }
    Ok(())
}

/// Copies the objects of each nested state into the top repository, where the
/// transfer to and from the other side happens.
pub async fn gather(root: &Path, states: &[RepoState], namespace: &str) -> Result<()> {
    for state in states.iter().filter(|s| !s.path.is_empty()) {
        let dir = join(root, &state.path);
        let top = common_dir(root).await?;
        let refspec = format!("{}:{}", state.commit, nested_ref(namespace, &state.path));
        let output = git_output(
            &dir,
            &["push", "--quiet", "--no-verify", "--force", &top, &refspec],
            &[],
        )
        .await?;
        if !output.status.success() {
            anyhow::bail!(
                "Could not gather {}: {}",
                state.path,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }
    Ok(())
}

/// The ref a nested repository's state is kept under in the top repository:
/// `namespace` followed by the path, hex-encoded so any path is a valid name.
pub fn nested_ref(namespace: &str, path: &str) -> String {
    let encoded: String = path.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{namespace}/{encoded}")
}

/// The path a nested ref under `namespace` stands for.
pub fn nested_path(namespace: &str, reference: &str) -> Option<String> {
    let encoded = reference.strip_prefix(namespace)?.strip_prefix('/')?;
    if encoded.len() % 2 != 0 {
        return None;
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let path = String::from_utf8(bytes).ok()?;
    let safe = !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && part != ".git");
    safe.then_some(path)
}

/// Merges `theirs` into the checkout at `root`, each repository against its
/// own state in `base`. A repository only `theirs` has takes its state.
/// Objects of `theirs` nested states come from the top's `namespace`.
pub async fn merge(
    root: &Path,
    base: &[RepoState],
    theirs: &[RepoState],
    namespace: &str,
) -> Result<Vec<String>> {
    let mut conflicts = Vec::new();
    for state in theirs {
        let dir = join(root, &state.path);
        match base.iter().find(|b| b.path == state.path) {
            Some(start) if state.path.is_empty() || checked_out(&dir) => {
                if !state.path.is_empty() {
                    take_objects(root, &dir, namespace, state).await?;
                }
                let merged = workstate::merge(&dir, &start.commit, &state.commit).await?;
                conflicts.extend(merged.conflicts.into_iter().map(|c| nest(&state.path, &c)));
            }
            _ => restore(root, std::slice::from_ref(state), namespace).await?,
        }
    }
    Ok(conflicts)
}

/// The files that differ between `from` and `to`, each prefixed with its
/// nested repository's path. A repository whose two states are not both in
/// its own object store (a nested result not taken in yet) is reported as a
/// whole, `<path>/`, rather than fetched, so listing changes writes no refs.
pub async fn changed_files(
    root: &Path,
    from: &[RepoState],
    to: &[RepoState],
) -> Result<Vec<String>> {
    let mut changed = Vec::new();
    for state in to {
        let dir = join(root, &state.path);
        let whole = || format!("{}/", state.path);
        let Some(start) = from.iter().find(|f| f.path == state.path) else {
            changed.push(whole());
            continue;
        };
        if start.commit == state.commit {
            continue;
        }
        let mut present = checked_out(&dir) || state.path.is_empty();
        for commit in [&start.commit, &state.commit] {
            if !present {
                break;
            }
            present = git_output(
                &dir,
                &["cat-file", "-e", &format!("{commit}^{{commit}}")],
                &[],
            )
            .await?
            .status
            .success();
        }
        if !present {
            changed.push(whole());
            continue;
        }
        let names = git(
            &dir,
            &[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                &start.commit,
                &state.commit,
            ],
        )
        .await?;
        changed.extend(
            names
                .split('\0')
                .filter(|name| !name.is_empty())
                .map(|name| nest(&state.path, name)),
        );
    }
    changed.sort();
    changed.dedup();
    Ok(changed)
}

/// The nested states kept under `namespace` in the top repository at `root`.
pub async fn listed(root: &Path, top: &str, namespace: &str) -> Result<Vec<RepoState>> {
    let output = git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &format!("{namespace}/"),
        ],
    )
    .await?;
    let mut states = vec![RepoState {
        path: String::new(),
        commit: top.to_string(),
    }];
    for line in output.lines() {
        let Some((reference, commit)) = line.split_once(' ') else {
            continue;
        };
        if let Some(path) = nested_path(namespace, reference) {
            states.push(RepoState {
                path,
                commit: commit.to_string(),
            });
        }
    }
    states.sort_by(|a, b| {
        depth(&a.path)
            .cmp(&depth(&b.path))
            .then(a.path.cmp(&b.path))
    });
    Ok(states)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn repo(dir: &Path, file: &str) {
        tokio::fs::create_dir_all(dir).await.unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.test"],
        ] {
            git(dir, args).await.unwrap();
        }
        tokio::fs::write(dir.join(file), "base\n").await.unwrap();
        git(dir, &["add", "-A"]).await.unwrap();
        git(dir, &["commit", "-q", "-m", "base"]).await.unwrap();
    }

    /// The top with a nested repository committed as a gitlink, and one more
    /// nested inside that, both with uncommitted changes.
    async fn nested_checkout(root: &Path) {
        repo(root, "top.txt").await;
        repo(&root.join("libs/inner"), "inner.txt").await;
        repo(&root.join("libs/inner/deep"), "deep.txt").await;
        git(&root.join("libs/inner"), &["add", "deep"])
            .await
            .unwrap();
        git(&root.join("libs/inner"), &["commit", "-q", "-m", "deep"])
            .await
            .unwrap();
        git(root, &["add", "libs/inner"]).await.unwrap();
        git(root, &["commit", "-q", "-m", "inner"]).await.unwrap();
        tokio::fs::write(root.join("libs/inner/inner.txt"), "edited\n")
            .await
            .unwrap();
        tokio::fs::write(root.join("libs/inner/deep/new.txt"), "untracked\n")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn changed_files_lists_each_repositorys_changes_by_path() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        nested_checkout(&root).await;
        let start = capture(&root).await.unwrap();
        tokio::fs::write(root.join("top.txt"), "changed\n")
            .await
            .unwrap();
        tokio::fs::write(root.join("libs/inner/added.txt"), "new\n")
            .await
            .unwrap();
        let now = capture(&root).await.unwrap();
        assert_eq!(
            changed_files(&root, &start, &now).await.unwrap(),
            ["libs/inner/added.txt", "top.txt"]
        );
        assert!(changed_files(&root, &now, &now).await.unwrap().is_empty());
        let unknown = [RepoState {
            path: "vendor/x".into(),
            commit: now[0].commit.clone(),
        }];
        assert_eq!(
            changed_files(&root, &start, &unknown).await.unwrap(),
            ["vendor/x/"]
        );
    }

    #[tokio::test]
    async fn nested_repositories_travel_and_are_made_on_the_other_side() {
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("local");
        nested_checkout(&local).await;
        let states = capture(&local).await.unwrap();
        assert_eq!(
            states.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            ["", "libs/inner", "libs/inner/deep"]
        );
        let namespace = "refs/chro/test-nested";
        gather(&local, &states, namespace).await.unwrap();
        git(&local, &["update-ref", "refs/chro/test", &states[0].commit])
            .await
            .unwrap();

        // The other side gets every object through the top repository only.
        let machine = temp.path().join("machine");
        tokio::fs::create_dir_all(&machine).await.unwrap();
        git(&machine, &["init", "-q", "-b", "main"]).await.unwrap();
        git(
            &machine,
            &[
                "fetch",
                "-q",
                local.to_str().unwrap(),
                "refs/chro/*:refs/chro/*",
            ],
        )
        .await
        .unwrap();
        let listed = listed(&machine, &states[0].commit, namespace)
            .await
            .unwrap();
        assert_eq!(listed, states);

        restore(&machine, &listed, namespace).await.unwrap();
        assert!(matches(&machine, &states).await.unwrap());
        assert_eq!(
            tokio::fs::read_to_string(machine.join("libs/inner/inner.txt"))
                .await
                .unwrap(),
            "edited\n"
        );
        assert_eq!(
            tokio::fs::read_to_string(machine.join("libs/inner/deep/new.txt"))
                .await
                .unwrap(),
            "untracked\n"
        );
        tokio::fs::write(machine.join("libs/inner/deep/deep.txt"), "changed there\n")
            .await
            .unwrap();
        assert!(
            !matches(&machine, &states).await.unwrap(),
            "a nested change breaks the match"
        );

        // Back on this side, a person's own nested repository fetches the
        // objects it lacks instead of borrowing the top's.
        let end = capture(&machine).await.unwrap();
        gather(&machine, &end, "refs/chro/back-nested")
            .await
            .unwrap();
        git(&machine, &["update-ref", "refs/chro/back", &end[0].commit])
            .await
            .unwrap();
        git(
            &local,
            &[
                "fetch",
                "-q",
                machine.to_str().unwrap(),
                "refs/chro/*:refs/chro/*",
            ],
        )
        .await
        .unwrap();
        restore(&local, &end, "refs/chro/back-nested")
            .await
            .unwrap();
        assert!(matches(&local, &end).await.unwrap());
        let alternates = local.join("libs/inner/.git/objects/info/alternates");
        assert!(
            !alternates.exists(),
            "the person's repository keeps its storage to itself"
        );
    }

    #[test]
    fn nested_refs_name_their_path_and_refuse_escapes() {
        let reference = nested_ref("refs/x", "libs/inner");
        assert_eq!(
            nested_path("refs/x", &reference).as_deref(),
            Some("libs/inner")
        );
        for bad in ["../up", "/abs", "a/./b", "a/.git/b", ""] {
            assert_eq!(
                nested_path("refs/x", &nested_ref("refs/x", bad)),
                None,
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn merging_reaches_into_nested_repositories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        nested_checkout(&root).await;
        let base = capture(&root).await.unwrap();
        tokio::fs::write(root.join("libs/inner/deep/deep.txt"), "theirs\n")
            .await
            .unwrap();
        let theirs = capture(&root).await.unwrap();
        restore(&root, &base, "refs/chro/unused").await.unwrap();
        tokio::fs::write(root.join("top.txt"), "ours\n")
            .await
            .unwrap();
        let conflicts = merge(&root, &base, &theirs, "refs/chro/unused")
            .await
            .unwrap();
        assert!(conflicts.is_empty());
        assert_eq!(
            tokio::fs::read_to_string(root.join("top.txt"))
                .await
                .unwrap(),
            "ours\n"
        );
        assert_eq!(
            tokio::fs::read_to_string(root.join("libs/inner/deep/deep.txt"))
                .await
                .unwrap(),
            "theirs\n"
        );
    }
}
