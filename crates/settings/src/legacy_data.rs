//! Reconcile historical desktop data layouts before starting the backend.

use std::fs;
use std::path::Path;

/// Preserve current entries, merge the old capitalized directory, then lift
/// the nested runtime data (including database journal files) to the root.
pub(crate) fn migrate(base: &Path) -> std::io::Result<()> {
    let old = base.join("Chro");
    let root = base.join("chro");
    if old.exists() && !root.exists() {
        fs::rename(&old, &root)?;
    } else if old.exists() && root.exists() {
        for entry in fs::read_dir(&old)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "could not read legacy data entry");
                    continue;
                }
            };
            if let Err(error) = merge_missing_entry(&entry, &root) {
                tracing::warn!(%error, path = %entry.path().display(), "could not merge legacy data entry");
            }
        }
    }
    let nested = root.join("chro");
    if !nested.is_dir() {
        return Ok(());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for entry in fs::read_dir(&nested)? {
        let entry = entry?;
        let mut target = root.join(entry.file_name());
        if target.exists() {
            let mut name = entry.file_name();
            name.push(format!(".legacy-{stamp}"));
            target = root.join(name);
        }
        if let Err(error) = fs::rename(entry.path(), target) {
            tracing::warn!(%error, path = %entry.path().display(), "could not flatten legacy data entry");
        }
    }
    if fs::read_dir(&nested)?.next().is_none() {
        fs::remove_dir(nested)?;
    }
    Ok(())
}

fn merge_missing_entry(entry: &fs::DirEntry, root: &Path) -> std::io::Result<()> {
    let target = root.join(entry.file_name());
    if target.exists() {
        return Ok(());
    }
    if entry.file_type()?.is_file() {
        let source = entry.path();
        let mut input = fs::File::open(&source)?;
        let mut staged = tempfile::NamedTempFile::new_in(root)?;
        staged
            .as_file()
            .set_permissions(input.metadata()?.permissions())?;
        std::io::copy(&mut input, staged.as_file_mut())?;
        staged.as_file().sync_all()?;
        // Publish complete bytes without replacing a newer destination.
        staged
            .persist_noclobber(target)
            .map_err(|error| error.error)?;
    } else if entry.file_type()?.is_dir() {
        fs::rename(entry.path(), target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitalized_and_nested_layouts_preserve_database_and_journals() {
        let base = tempfile::tempdir().unwrap();
        let nested = base.path().join("Chro/chro");
        fs::create_dir_all(&nested).unwrap();
        for name in ["db.sqlite", "db.sqlite-wal", "db.sqlite-shm"] {
            fs::write(nested.join(name), name).unwrap();
        }
        migrate(base.path()).unwrap();
        for name in ["db.sqlite", "db.sqlite-wal", "db.sqlite-shm"] {
            assert_eq!(
                fs::read(base.path().join("chro").join(name)).unwrap(),
                name.as_bytes()
            );
        }
        assert!(!base.path().join("chro/chro").exists());
        migrate(base.path()).unwrap();
    }

    #[test]
    fn merged_files_keep_an_independent_legacy_copy_and_current_conflicts() {
        let base = tempfile::tempdir().unwrap();
        let old = base.path().join("old");
        let root = base.path().join("new");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(old.join("db.sqlite"), "legacy").unwrap();
        let entry = fs::read_dir(&old).unwrap().next().unwrap().unwrap();
        merge_missing_entry(&entry, &root).unwrap();
        fs::write(old.join("db.sqlite"), "later legacy edit").unwrap();
        assert_eq!(fs::read(root.join("db.sqlite")).unwrap(), b"legacy");
        fs::write(root.join("db.sqlite"), "current").unwrap();
        merge_missing_entry(&entry, &root).unwrap();
        assert_eq!(fs::read(root.join("db.sqlite")).unwrap(), b"current");
    }

    #[test]
    fn conflicts_keep_current_data_and_preserve_legacy_copy() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("chro");
        fs::create_dir_all(root.join("chro")).unwrap();
        fs::write(root.join("db.sqlite"), "current").unwrap();
        fs::write(root.join("chro/db.sqlite"), "legacy").unwrap();
        migrate(base.path()).unwrap();
        assert_eq!(fs::read(root.join("db.sqlite")).unwrap(), b"current");
        let backup = fs::read_dir(root)
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("db.sqlite.legacy-")
            })
            .unwrap();
        assert_eq!(fs::read(backup.path()).unwrap(), b"legacy");
    }
}
