//! Reconcile historical desktop data layouts before starting the backend.

use std::fs;
use std::path::Path;

/// Preserve current entries, merge the old capitalized directory, then lift
/// nested runtime data. SQLite units are backed up together and retained.
pub(crate) fn migrate(base: &Path) -> std::io::Result<()> {
    fs::create_dir_all(base)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(base.join(".chro-legacy-migration.lock"))?;
    lock.lock()?;
    let old = base.join("Chro");
    let root = base.join("chro");
    if old.exists() && !root.exists() {
        fs::rename(&old, &root)?;
    } else if old.exists() && root.exists() && fs::canonicalize(&old)? != fs::canonicalize(&root)? {
        backup_database_unit(&old, &root)?;
        for entry in fs::read_dir(&old)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "could not read legacy data entry");
                    continue;
                }
            };
            if is_database_member(&entry.file_name()) {
                continue;
            }
            if let Err(error) = merge_missing_entry(&entry, &root) {
                tracing::warn!(%error, path = %entry.path().display(), "could not merge legacy data entry");
            }
        }
    }
    let nested = root.join("chro");
    if !nested.is_dir() {
        return Ok(());
    }
    backup_database_unit(&nested, &root)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for entry in fs::read_dir(&nested)? {
        let entry = entry?;
        if is_database_member(&entry.file_name()) {
            continue;
        }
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

/// Import the Linux desktop's former config-directory profile into the
/// shared data-directory profile. Keep the SQLite source and its journals.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn migrate_profile(source: &Path, target: &Path) -> std::io::Result<()> {
    if !source.is_dir() || source == target {
        return Ok(());
    }
    fs::create_dir_all(target)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target.join(".chro-path-migration.lock"))?;
    lock.lock()?;
    backup_database_unit(source, target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if !is_database_member(&entry.file_name()) {
            merge_missing_entry(&entry, target)?;
        }
    }
    Ok(())
}

/// Executor profiles used to live at `data/com.chro-ai.chro` on every OS,
/// while config used ProjectDirs. Preserve the old file at the shared path.
pub(crate) fn migrate_executor_profiles(source: &Path, target: &Path) -> std::io::Result<()> {
    if source == target || !source.join("profiles.json").is_file() {
        return Ok(());
    }
    fs::create_dir_all(target)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target.join(".chro-path-migration.lock"))?;
    lock.lock()?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if entry.file_name() == "profiles.json" {
            merge_missing_entry(&entry, target)?;
        }
    }
    Ok(())
}

const DATABASE_MEMBERS: [&str; 3] = ["db.sqlite", "db.sqlite-wal", "db.sqlite-shm"];

fn is_database_member(name: &std::ffi::OsStr) -> bool {
    DATABASE_MEMBERS.iter().any(|member| name == *member)
}

/// SQLite owns the database/WAL/SHM consistency boundary. Publish a complete
/// backup as one file and retain the original unit, including on any failure.
/// If any current member exists, leave the entire legacy unit in its directory.
fn backup_database_unit(source: &Path, root: &Path) -> std::io::Result<()> {
    if DATABASE_MEMBERS.iter().any(|name| root.join(name).exists()) {
        return Ok(());
    }
    let database = source.join("db.sqlite");
    if !database.exists() {
        if DATABASE_MEMBERS[1..]
            .iter()
            .any(|name| source.join(name).exists())
        {
            return Err(std::io::Error::other(
                "legacy SQLite journals have no database",
            ));
        }
        return Ok(());
    }
    let backup = || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let connection = rusqlite::Connection::open_with_flags(
            &database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let staged = tempfile::NamedTempFile::new_in(root)?;
        connection.backup(rusqlite::DatabaseName::Main, staged.path(), None)?;
        // A restored WAL-mode header must not require companion files at the
        // new location. Checkpoint and close before the single-file publish.
        let snapshot = rusqlite::Connection::open(staged.path())?;
        snapshot.pragma_update(None, "journal_mode", "DELETE")?;
        snapshot.close().map_err(|(_, error)| error)?;
        staged
            .as_file()
            .set_permissions(fs::metadata(&database)?.permissions())?;
        staged.as_file().sync_all()?;
        // Recheck companions too: never attach an unrelated WAL to the backup.
        if DATABASE_MEMBERS.iter().any(|name| root.join(name).exists()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "database destination changed during migration",
            )
            .into());
        }
        staged
            .persist_noclobber(root.join("db.sqlite"))
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        fs::File::open(root)?.sync_all()?;
        Ok(())
    };
    backup().map_err(std::io::Error::other)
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
    fn migration_snapshots_committed_wal_without_moving_the_live_source() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("chro/chro");
        fs::create_dir_all(&source).unwrap();
        let connection = rusqlite::Connection::open(source.join("db.sqlite")).unwrap();
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('committed');").unwrap();
        assert!(source.join("db.sqlite-wal").exists());
        migrate(base.path()).unwrap();
        assert!(source.join("db.sqlite").exists());
        assert!(source.join("db.sqlite-wal").exists());
        let migrated = rusqlite::Connection::open(base.path().join("chro/db.sqlite")).unwrap();
        assert_eq!(
            migrated
                .query_row("SELECT body FROM notes", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "committed"
        );
        assert!(!base.path().join("chro/db.sqlite-wal").exists());
        migrate(base.path()).unwrap();
    }

    #[test]
    fn failed_backup_keeps_the_source_and_never_publishes_a_database() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("chro");
        let source = root.join("chro");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("db.sqlite"), b"not a SQLite database").unwrap();
        assert!(migrate(base.path()).is_err());
        assert_eq!(
            fs::read(source.join("db.sqlite")).unwrap(),
            b"not a SQLite database"
        );
        assert!(!root.join("db.sqlite").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn database_conflicts_never_attach_legacy_journals_to_current_database() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("chro");
        fs::create_dir_all(root.join("chro")).unwrap();
        fs::write(root.join("db.sqlite"), "current").unwrap();
        for name in ["db.sqlite", "db.sqlite-wal", "db.sqlite-shm"] {
            fs::write(root.join("chro").join(name), name).unwrap();
        }
        migrate(base.path()).unwrap();
        assert!(!root.join("db.sqlite-wal").exists());
        assert!(!root.join("db.sqlite-shm").exists());
    }

    #[test]
    fn capitalized_and_nested_layouts_preserve_database_and_journals() {
        let base = tempfile::tempdir().unwrap();
        let nested = base.path().join("Chro/chro");
        fs::create_dir_all(&nested).unwrap();
        let connection = rusqlite::Connection::open(nested.join("db.sqlite")).unwrap();
        connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('legacy');").unwrap();
        migrate(base.path()).unwrap();
        let migrated = rusqlite::Connection::open(base.path().join("chro/db.sqlite")).unwrap();
        assert_eq!(
            migrated
                .query_row("SELECT body FROM notes", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "legacy"
        );
        assert!(base.path().join("chro/chro/db.sqlite").exists());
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
        assert_eq!(fs::read(root.join("chro/db.sqlite")).unwrap(), b"legacy");
    }
}

#[cfg(test)]
mod profile_path_tests {
    use super::*;

    #[test]
    fn config_to_data_migration_keeps_wal_source_and_current_data() {
        let base = tempfile::tempdir().unwrap();
        let source = base.path().join("config/chro");
        let target = base.path().join("data/chro");
        fs::create_dir_all(&source).unwrap();
        let source_db = rusqlite::Connection::open(source.join("db.sqlite")).unwrap();
        source_db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('committed');").unwrap();
        fs::write(source.join("settings.json"), "old").unwrap();
        migrate_profile(&source, &target).unwrap();
        let migrated = rusqlite::Connection::open(target.join("db.sqlite")).unwrap();
        let body: String = migrated
            .query_row("SELECT body FROM notes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(body, "committed");
        assert!(source.join("db.sqlite-wal").exists());
        assert_eq!(
            fs::read_to_string(target.join("settings.json")).unwrap(),
            "old"
        );
        fs::write(target.join("settings.json"), "current").unwrap();
        source_db
            .execute("INSERT INTO notes VALUES ('later')", [])
            .unwrap();
        migrate_profile(&source, &target).unwrap();
        assert_eq!(
            migrated
                .query_row("SELECT COUNT(*) FROM notes", [], |row| row.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            fs::read_to_string(target.join("settings.json")).unwrap(),
            "current"
        );
    }
}

#[cfg(test)]
mod executor_profile_path_tests {
    use super::*;
    #[test]
    fn old_executor_profiles_are_copied_without_overwriting_current_profiles() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("old");
        let target = root.path().join("current");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("profiles.json"), "custom variants").unwrap();
        fs::write(source.join("unrelated.json"), "do not import").unwrap();
        migrate_executor_profiles(&source, &target).unwrap();
        assert_eq!(
            fs::read(target.join("profiles.json")).unwrap(),
            b"custom variants"
        );
        assert!(source.join("profiles.json").exists());
        assert!(!target.join("unrelated.json").exists());
        fs::write(target.join("profiles.json"), "current").unwrap();
        migrate_executor_profiles(&source, &target).unwrap();
        assert_eq!(fs::read(target.join("profiles.json")).unwrap(), b"current");
    }
}
