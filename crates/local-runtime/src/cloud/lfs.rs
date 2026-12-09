//! Git LFS content in a working state. A tree holds only pointers; the
//! content lives in the repository's LFS storage. Moving a state therefore
//! moves the objects its pointers name, and restoring a state writes their
//! content into the working tree where the objects are present. Pointers
//! whose objects are missing stay pointers, as a checkout without the objects
//! would leave them, instead of failing the whole restore.
use super::git::{git, git_input, git_output};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

const POINTER_MAX: u64 = 1024;
const SPEC: &str = "version https://git-lfs.github.com/spec/v1\n";

/// A pointer file in a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointer {
    pub path: String,
    pub oid: String,
}

/// The id git-lfs gives `content`.
pub fn object_id(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

pub fn valid_oid(oid: &str) -> bool {
    oid.len() == 64
        && oid
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn parse_pointer(text: &str) -> Option<String> {
    let rest = text.strip_prefix(SPEC)?;
    let oid = rest
        .lines()
        .find_map(|line| line.strip_prefix("oid sha256:"))?;
    valid_oid(oid).then(|| oid.to_string())
}

/// The LFS pointers in `commit`'s tree in the repository at `repo`.
pub async fn pointers(repo: &Path, commit: &str) -> Result<Vec<Pointer>> {
    let listing = git(
        repo,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            "--format=%(objecttype) %(objectname) %(objectsize)\t%(path)",
            commit,
        ],
    )
    .await?;
    let candidates: Vec<(String, String)> = listing
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let mut fields = meta.split(' ');
            let (kind, id, size) = (fields.next()?, fields.next()?, fields.next()?);
            (kind == "blob" && size.parse::<u64>().ok()? <= POINTER_MAX)
                .then(|| (id.to_string(), path.to_string()))
        })
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    // Only paths git-lfs filters hold pointers; read the attributes as the
    // tree itself sets them.
    let paths: String = candidates
        .iter()
        .map(|(_, path)| format!("{path}\0"))
        .collect();
    let source = format!("--source={commit}");
    let attributes = git_input(
        repo,
        &["check-attr", "-z", "--stdin", &source, "filter"],
        &[],
        Some(paths.as_bytes()),
    )
    .await?;
    if !attributes.status.success() {
        bail!(
            "git check-attr: {}",
            String::from_utf8_lossy(&attributes.stderr).trim()
        );
    }
    let fields: Vec<&[u8]> = attributes.stdout.split(|&b| b == 0).collect();
    let filtered: std::collections::HashSet<String> = fields
        .chunks(3)
        .filter(|triple| triple.len() == 3 && triple[2] == b"lfs")
        .map(|triple| String::from_utf8_lossy(triple[0]).into_owned())
        .collect();
    let candidates: Vec<(String, String)> = candidates
        .into_iter()
        .filter(|(_, path)| filtered.contains(path))
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    // One git process reads every candidate: "<id> blob <size>\n<content>\n" each.
    let ids: String = candidates.iter().map(|(id, _)| format!("{id}\n")).collect();
    let batch = git_input(repo, &["cat-file", "--batch"], &[], Some(ids.as_bytes())).await?;
    if !batch.status.success() {
        bail!(
            "git cat-file: {}",
            String::from_utf8_lossy(&batch.stderr).trim()
        );
    }
    let mut found = Vec::new();
    let mut rest = batch.stdout.as_slice();
    for (_, path) in candidates {
        let header_end = rest
            .iter()
            .position(|&b| b == b'\n')
            .context("Short cat-file output")?;
        let header = String::from_utf8_lossy(&rest[..header_end]).to_string();
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .context("Unreadable cat-file header")?;
        let body = rest
            .get(header_end + 1..header_end + 1 + size)
            .context("Short cat-file output")?;
        if let Some(oid) = parse_pointer(&String::from_utf8_lossy(body)) {
            found.push(Pointer { path, oid });
        }
        rest = rest.get(header_end + 2 + size..).unwrap_or_default();
    }
    Ok(found)
}

/// Where the repository at `repo` keeps LFS objects, as git-lfs resolves it.
pub async fn storage(repo: &Path) -> Result<PathBuf> {
    let common = PathBuf::from(
        git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?,
    );
    let configured = git_output(repo, &["config", "--get", "lfs.storage"], &[]).await?;
    let configured = String::from_utf8_lossy(&configured.stdout)
        .trim()
        .to_string();
    Ok(if configured.is_empty() {
        common.join("lfs")
    } else if Path::new(&configured).is_absolute() {
        PathBuf::from(configured)
    } else {
        common.join(configured)
    })
}

pub fn object_path(storage: &Path, oid: &str) -> PathBuf {
    storage
        .join("objects")
        .join(&oid[0..2])
        .join(&oid[2..4])
        .join(oid)
}

/// Stores `bytes` as the object `oid` in `storage`, refusing content whose
/// hash is not `oid`.
pub async fn store(storage: &Path, oid: &str, bytes: &[u8]) -> Result<()> {
    if !valid_oid(oid) {
        bail!("Invalid LFS object id");
    }
    if object_id(bytes) != oid {
        bail!("LFS object content does not match its id");
    }
    let path = object_path(storage, oid);
    let dir = path.parent().context("Invalid LFS object path")?;
    tokio::fs::create_dir_all(dir).await?;
    let staging = dir.join(format!(".{oid}.partial"));
    let mut file = tokio::fs::File::create(&staging).await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    tokio::fs::rename(&staging, &path).await?;
    Ok(())
}

/// Stores the file at `staged` (in the same file system as `storage`) as the
/// object `oid`, refusing content whose hash is not `oid`.
pub async fn store_file(storage: &Path, oid: &str, staged: &Path) -> Result<()> {
    if !valid_oid(oid) {
        bail!("Invalid LFS object id");
    }
    let mut file = tokio::fs::File::open(staged).await?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = tokio::io::AsyncReadExt::read(&mut file, &mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if format!("{:x}", hasher.finalize()) != oid {
        let _ = tokio::fs::remove_file(staged).await;
        bail!("LFS object content does not match its id");
    }
    let path = object_path(storage, oid);
    tokio::fs::create_dir_all(path.parent().context("Invalid LFS object path")?).await?;
    tokio::fs::rename(staged, &path).await?;
    Ok(())
}

/// Writes the content of each pointer in `tree` whose object is present
/// into the working tree, where the file still holds the pointer, and returns
/// the paths written.
pub async fn smudge(repo: &Path, tree: &str) -> Result<Vec<String>> {
    let found = pointers(repo, tree).await?;
    let mut written = Vec::new();
    if found.is_empty() {
        return Ok(written);
    }
    let storage = storage(repo).await?;
    for pointer in found {
        let object = object_path(&storage, &pointer.oid);
        let target = repo.join(&pointer.path);
        let on_disk = tokio::fs::read(&target).await.unwrap_or_default();
        let still_pointer = on_disk.len() as u64 <= POINTER_MAX
            && parse_pointer(&String::from_utf8_lossy(&on_disk)).as_deref()
                == Some(pointer.oid.as_str());
        if still_pointer && object.is_file() {
            let staging = target.with_file_name(format!(
                ".{}.chro-lfs",
                target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("object")
            ));
            tokio::fs::copy(&object, &staging).await?;
            let permissions = tokio::fs::metadata(&target).await?.permissions();
            tokio::fs::set_permissions(&staging, permissions).await?;
            tokio::fs::rename(&staging, &target).await?;
            written.push(pointer.path);
        }
    }
    Ok(written)
}

/// Turns on git-lfs's filters for the repository at `repo` alone, so adding
/// files stores their content as LFS objects the way the person's computer
/// does. Without git-lfs on the machine, pointers stay pointers.
pub async fn enable(repo: &Path) -> Result<()> {
    let installed = git_output(repo, &["lfs", "version"], &[]).await?;
    if installed.status.success() {
        // Filters only: chro runs git without hooks, so none are installed.
        git(
            repo,
            &["lfs", "install", "--local", "--skip-smudge", "--skip-repo"],
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer_text(oid: &str, size: usize) -> String {
        format!("{SPEC}oid sha256:{oid}\nsize {size}\n")
    }

    #[test]
    fn only_well_formed_pointers_count() {
        let oid = "a".repeat(64);
        assert_eq!(parse_pointer(&pointer_text(&oid, 3)), Some(oid));
        assert_eq!(parse_pointer("hello"), None);
        assert_eq!(parse_pointer(&pointer_text("../../etc", 3)), None);
        assert!(!valid_oid(&"A".repeat(64)));
    }

    #[tokio::test]
    async fn objects_are_checked_and_pointers_with_objects_get_their_content() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        tokio::fs::create_dir_all(&repo).await.unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.test"],
        ] {
            git(&repo, args).await.unwrap();
        }
        let content = b"large binary content".to_vec();
        let oid = format!("{:x}", Sha256::digest(&content));
        let missing = "b".repeat(64);
        tokio::fs::write(
            repo.join(".gitattributes"),
            "*.bin filter=lfs diff=lfs merge=lfs -text\n",
        )
        .await
        .unwrap();
        tokio::fs::write(repo.join("model.bin"), pointer_text(&oid, content.len()))
            .await
            .unwrap();
        tokio::fs::write(repo.join("lookalike.txt"), pointer_text(&oid, 3))
            .await
            .unwrap();
        tokio::fs::write(repo.join("absent.bin"), pointer_text(&missing, 9))
            .await
            .unwrap();
        git(&repo, &["add", "-A"]).await.unwrap();
        git(&repo, &["commit", "-q", "-m", "pointers"])
            .await
            .unwrap();

        let found = pointers(&repo, "HEAD").await.unwrap();
        assert_eq!(
            found.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            ["absent.bin", "model.bin"],
            "pointer text outside LFS paths is just text"
        );
        let storage = storage(&repo).await.unwrap();
        assert!(store(&storage, &oid, b"tampered").await.is_err());
        store(&storage, &oid, &content).await.unwrap();

        smudge(&repo, "HEAD").await.unwrap();
        assert_eq!(
            tokio::fs::read(repo.join("model.bin")).await.unwrap(),
            content
        );
        assert!(
            tokio::fs::read_to_string(repo.join("absent.bin"))
                .await
                .unwrap()
                .starts_with(SPEC),
            "a pointer without its object stays a pointer"
        );
    }
}
