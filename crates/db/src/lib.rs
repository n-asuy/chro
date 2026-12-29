use std::{io, path::Path, time::Duration};

use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    Error, Pool, Sqlite,
};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

const RECLAIM_MIN_FREE_PAGES: i64 = 512;
const RECLAIM_MIN_FREE_BYTES: i64 = 8 * 1024 * 1024;
const RECLAIM_MIN_FREE_RATIO: f64 = 0.20;

pub mod models;
pub mod plugins;
pub mod slug;
pub mod types;

/// Database service providing connection pool and utilities
#[derive(Clone)]
pub struct DBService {
    pool: Pool<Sqlite>,
}

impl DBService {
    /// Create a new DBService with default database path
    ///
    /// Database will be created at the default location if it doesn't exist.
    /// Migrations will be run automatically.
    pub async fn new() -> Result<Self, Error> {
        Self::new_with_path(Self::default_path()).await
    }

    /// Create a new DBService with custom database path
    ///
    /// # Arguments
    /// * `db_path` - Path to the SQLite database file
    pub async fn new_with_path<P: AsRef<Path>>(db_path: P) -> Result<Self, Error> {
        let pool = Self::create_pool(db_path).await?;
        Ok(Self { pool })
    }

    /// Get a reference to the connection pool
    pub fn pool(&self) -> &Pool<Sqlite> {
        &self.pool
    }

    /// Get the current database schema version
    pub async fn schema_version(&self) -> Result<i32, Error> {
        let row: (String,) =
            sqlx::query_as("SELECT value FROM app_meta WHERE key = 'db_schema_version'")
                .fetch_one(&self.pool)
                .await?;

        row.0.parse::<i32>().map_err(|e| {
            Error::Decode(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Invalid schema version: {}", e),
            )))
        })
    }

    /// Id of this database, made on first use and kept with it, for values
    /// stored outside it that mean something only in one database.
    pub async fn database_id(&self) -> Result<String, Error> {
        const READ: &str = "SELECT value FROM app_meta WHERE key = 'database_id'";
        if let Some(id) = sqlx::query_scalar(READ).fetch_optional(&self.pool).await? {
            return Ok(id);
        }
        sqlx::query("INSERT OR IGNORE INTO app_meta(key, value) VALUES ('database_id', ?)")
            .bind(Uuid::new_v4().to_string())
            .execute(&self.pool)
            .await?;
        sqlx::query_scalar(READ).fetch_one(&self.pool).await
    }

    /// Get default database path
    ///
    /// Returns path to db.sqlite in the application data directory.
    /// On macOS: ~/Library/Application Support/chro/db.sqlite
    /// On Linux: ~/.local/share/chro/db.sqlite
    /// On Windows: %APPDATA%/chro/db.sqlite
    pub fn default_path() -> std::path::PathBuf {
        settings::server_database_path()
    }

    /// Run lightweight SQLite maintenance and compact the DB file only when a
    /// meaningful amount of space is sitting in the freelist.
    pub async fn reclaim_space_if_needed(&self) -> Result<bool, Error> {
        sqlx::query("PRAGMA optimize").execute(&self.pool).await?;

        let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(&self.pool)
            .await?;
        let freelist_count: i64 = sqlx::query_scalar("PRAGMA freelist_count")
            .fetch_one(&self.pool)
            .await?;

        if page_count <= 0 || freelist_count < RECLAIM_MIN_FREE_PAGES {
            return Ok(false);
        }

        let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
            .fetch_one(&self.pool)
            .await?;
        let free_bytes = freelist_count.saturating_mul(page_size);
        let free_ratio = freelist_count as f64 / page_count as f64;

        if free_bytes < RECLAIM_MIN_FREE_BYTES || free_ratio < RECLAIM_MIN_FREE_RATIO {
            return Ok(false);
        }

        sqlx::query("VACUUM").execute(&self.pool).await?;
        Ok(true)
    }

    async fn create_pool<P>(db_path: P) -> Result<Pool<Sqlite>, Error>
    where
        P: AsRef<Path>,
    {
        let db_path = db_path.as_ref();

        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                Error::Io(std::io::Error::other(format!(
                    "Failed to create database directory: {}",
                    e
                )))
            })?;
        }

        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .busy_timeout(Duration::from_secs(15))
            // Readers no longer block the single writer during large initial
            // snapshots; NORMAL is SQLite's recommended durability trade-off
            // for WAL and avoids an fsync on every small event write.
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);

        let pool = SqlitePoolOptions::new()
            .max_connections(10)
            .connect_with(options)
            .await?;

        migrate_legacy_task_run_logs(&pool, db_path).await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(pool)
    }
}

/// Starts a transaction that writes. It takes the write lock at its start, so
/// a concurrent writer waits for it (the busy timeout) instead of committing
/// in between: under WAL that would fail this transaction's first write after
/// a read at once with `SQLITE_BUSY_SNAPSHOT`, which no timeout retries.
pub async fn begin_write(pool: &Pool<Sqlite>) -> Result<sqlx::Transaction<'static, Sqlite>, Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

/// Move logs written by pre-JSONL versions out of SQLite before the schema
/// migration drops `task_run_logs`.
///
/// The DB transaction is committed only after every missing run file has been
/// atomically installed. If file I/O fails, the table remains available for a
/// later retry. A non-empty JSONL file is already the canonical source for that
/// run and is therefore never overwritten with older DB chunks.
async fn migrate_legacy_task_run_logs(pool: &Pool<Sqlite>, db_path: &Path) -> Result<u64, Error> {
    let table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_run_logs')",
    )
    .fetch_one(pool)
    .await?;
    if !table_exists {
        return Ok(0);
    }

    let mut conn = pool.acquire().await?;
    sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

    let result = async {
        let table_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_run_logs')",
        )
        .fetch_one(&mut *conn)
        .await?;

        if !table_exists {
            return Ok(0);
        }

        let run_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT DISTINCT task_run_id FROM task_run_logs ORDER BY task_run_id")
                .fetch_all(&mut *conn)
                .await?;
        let runs_dir = db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("logs")
            .join("runs");
        tokio::fs::create_dir_all(&runs_dir)
            .await
            .map_err(Error::Io)?;

        let mut exported = 0_u64;
        for run_id in run_ids {
            let target = runs_dir.join(format!("{run_id}.jsonl"));
            match tokio::fs::metadata(&target).await {
                Ok(metadata) if metadata.len() > 0 => continue,
                Ok(_) => tokio::fs::remove_file(&target).await.map_err(Error::Io)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::Io(error)),
            }

            let temporary = runs_dir.join(format!(".{run_id}.jsonl.migrating"));
            let mut file = tokio::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&temporary)
                .await
                .map_err(Error::Io)?;

            let mut last_sequence = -1_i64;
            loop {
                let chunk: Option<(i64, String)> = sqlx::query_as(
                    "SELECT sequence_number, logs_jsonl
                     FROM task_run_logs
                     WHERE task_run_id = ? AND sequence_number > ?
                     ORDER BY sequence_number ASC
                     LIMIT 1",
                )
                .bind(run_id)
                .bind(last_sequence)
                .fetch_optional(&mut *conn)
                .await?;

                let Some((sequence, logs_jsonl)) = chunk else {
                    break;
                };
                file.write_all(logs_jsonl.as_bytes())
                    .await
                    .map_err(Error::Io)?;
                if !logs_jsonl.is_empty() && !logs_jsonl.ends_with('\n') {
                    file.write_all(b"\n").await.map_err(Error::Io)?;
                }
                last_sequence = sequence;
            }

            file.flush().await.map_err(Error::Io)?;
            file.sync_all().await.map_err(Error::Io)?;
            drop(file);
            tokio::fs::rename(&temporary, &target)
                .await
                .map_err(Error::Io)?;
            exported += 1;
        }

        sqlx::query("DROP TABLE task_run_logs")
            .execute(&mut *conn)
            .await?;
        Ok(exported)
    }
    .await;

    match result {
        Ok(exported) => {
            sqlx::query("COMMIT").execute(&mut *conn).await?;
            if exported > 0 {
                tracing::info!(exported, "migrated legacy task run logs to JSONL");
            }
            Ok(exported)
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write transaction that reads before it writes, while another
    /// connection commits a write in between, still commits: it holds the
    /// write lock from its start, so the other writer waits for it instead of
    /// invalidating its snapshot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_write_transaction_that_reads_first_survives_a_concurrent_writer() {
        let dir = tempfile::tempdir().unwrap();
        let db = DBService::new_with_path(dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let pool = db.pool().clone();
        sqlx::query("CREATE TABLE counter (value INTEGER NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO counter (value) VALUES (0)")
            .execute(&pool)
            .await
            .unwrap();

        let mut tx = begin_write(&pool).await.unwrap();
        let read: i64 = sqlx::query_scalar("SELECT value FROM counter")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let other = tokio::spawn({
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE counter SET value = value + 10")
                    .execute(&pool)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        sqlx::query("UPDATE counter SET value = ?")
            .bind(read + 1)
            .execute(&mut *tx)
            .await
            .expect("the write after the read commits");
        tx.commit().await.unwrap();
        other
            .await
            .unwrap()
            .expect("the other writer waits, then commits");

        let value: i64 = sqlx::query_scalar("SELECT value FROM counter")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(value, 11, "the other writer ran after the transaction");
    }

    #[test]
    fn embedded_migrations_include_shared_schema_versions() {
        let migrator = sqlx::migrate!("./migrations");
        let versions: Vec<_> = migrator.iter().map(|migration| migration.version).collect();
        for version in [
            20260917000001,
            20260923000001,
            20261025000001,
            20261031000001,
            20261031000002,
        ] {
            assert!(versions.contains(&version), "missing migration {version}");
        }
    }

    /// A pool whose schema stops just before `version`, built from the
    /// migration files older than it.
    async fn pool_migrated_before(version: i64, dir: &Path) -> Pool<Sqlite> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let older = dir.join("migrations");
        std::fs::create_dir(&older).unwrap();
        for entry in std::fs::read_dir(&source).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let file_version: i64 = name.split('_').next().unwrap().parse().unwrap();
            if file_version < version {
                std::fs::copy(entry.path(), older.join(&name)).unwrap();
            }
        }
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate::Migrator::new(older.as_path())
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap();
        pool
    }

    async fn worktree_branch(pool: &Pool<Sqlite>, path: &str) -> Option<String> {
        sqlx::query_scalar("SELECT branch FROM worktrees WHERE path = ?")
            .bind(path)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Legacy checkout paths get a branch identity only when their records
    /// name exactly one branch. A repository checkout that sessions ran in
    /// directly records many branches and owns none; one of them is also the
    /// only branch of a real worktree. A branch checked out at several paths
    /// over time belongs to the most recently used one.
    #[tokio::test]
    async fn worktrees_migration_assigns_unambiguous_branches() {
        let dir = tempfile::tempdir().unwrap();
        let pool = legacy_worktree_pool(dir.path()).await;

        for (path, expected) in [
            ("/repo", None),
            ("/wt/a", Some("ch/a")),
            ("/wt/c", Some("ch/c")),
            ("/wt/d-old", None),
            ("/wt/d-new", Some("ch/d")),
        ] {
            assert_eq!(
                worktree_branch(&pool, path).await.as_deref(),
                expected,
                "{path}"
            );
        }
    }

    /// Startup marks leftover runs failed. A run in a repository checkout
    /// whose branch has only a pathless identity must not move that identity
    /// onto the checkout path, which another worktree row already owns.
    #[tokio::test]
    async fn updating_a_legacy_run_keeps_existing_worktree_paths() {
        let dir = tempfile::tempdir().unwrap();
        let pool = legacy_worktree_pool(dir.path()).await;

        sqlx::query("UPDATE task_runs SET status = 'failed'")
            .execute(&pool)
            .await
            .expect("legacy runs can change status");
        sqlx::query("UPDATE task_records SET status = 'failed'")
            .execute(&pool)
            .await
            .expect("legacy sessions can change status");

        assert_eq!(worktree_branch(&pool, "/repo").await, None);
    }

    /// One repository with runs at the shapes found in long-lived databases,
    /// migrated to the current schema.
    async fn legacy_worktree_pool(dir: &Path) -> Pool<Sqlite> {
        let pool = pool_migrated_before(20261211230002, dir).await;
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path) VALUES ('p', 'repo', '/repo')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let runs = [
            ("checkout-a", "/repo", "ch/a", "2026-01-01"),
            ("checkout-b", "/repo", "ch/b", "2026-01-01"),
            ("worktree-a", "/wt/a", "ch/a", "2026-01-01"),
            ("worktree-c", "/wt/c", "ch/c", "2026-01-01"),
            ("worktree-d-old", "/wt/d-old", "ch/d", "2026-01-01"),
            ("worktree-d-new", "/wt/d-new", "ch/d", "2026-02-01"),
        ];
        for (task, path, branch, created_at) in runs {
            sqlx::query(
                "INSERT INTO task_records (id, project_id, title, worktree_path, branch, status, created_at)
                 VALUES (?1, 'p', ?1, ?2, ?3, 'in_progress', ?4)",
            )
            .bind(task)
            .bind(path)
            .bind(branch)
            .bind(created_at)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO task_runs (id, task_id, workspace_path, branch_name, status, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'running', ?5)",
            )
            .bind(format!("run-{task}"))
            .bind(task)
            .bind(path)
            .bind(branch)
            .bind(created_at)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("the worktrees migration applies to legacy data");
        pool
    }

    async fn create_legacy_log_db(db_path: &Path, run_id: Uuid, chunks: &[&str]) {
        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE task_run_logs (
                task_run_id TEXT NOT NULL,
                sequence_number INTEGER NOT NULL,
                logs_jsonl TEXT NOT NULL,
                byte_size INTEGER NOT NULL,
                inserted_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (task_run_id, sequence_number)
             )",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (sequence, chunk) in chunks.iter().enumerate() {
            sqlx::query(
                "INSERT INTO task_run_logs (task_run_id, sequence_number, logs_jsonl, byte_size)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(run_id)
            .bind(sequence as i64)
            .bind(chunk)
            .bind(chunk.len() as i64)
            .execute(&pool)
            .await
            .unwrap();
        }
        pool.close().await;
    }

    #[tokio::test]
    async fn test_db_creation() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.db");

        let db = DBService::new_with_path(&db_path).await.unwrap();
        assert!(db_path.exists());

        // Verify schema version
        let version = db.schema_version().await.unwrap();
        assert_eq!(version, 5);
    }

    #[tokio::test]
    async fn test_db_creation_with_nested_path() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("nested").join("deep").join("test.db");

        // Should create parent directories automatically
        let _db = DBService::new_with_path(&db_path).await.unwrap();
        assert!(db_path.exists());
        assert!(db_path.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn legacy_task_run_logs_are_exported_before_table_is_dropped() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("legacy.db");
        let run_id = Uuid::new_v4();
        create_legacy_log_db(
            &db_path,
            run_id,
            &[
                r#"{"type":"stdout","payload":"one"}"#,
                r#"{"type":"finished"}"#,
            ],
        )
        .await;

        let db = DBService::new_with_path(&db_path).await.unwrap();
        let log_path = temp_dir
            .path()
            .join("logs")
            .join("runs")
            .join(format!("{run_id}.jsonl"));
        let migrated = tokio::fs::read_to_string(log_path).await.unwrap();
        assert_eq!(
            migrated,
            "{\"type\":\"stdout\",\"payload\":\"one\"}\n{\"type\":\"finished\"}\n"
        );

        let table_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'task_run_logs')",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert!(!table_exists);
    }

    #[tokio::test]
    async fn legacy_log_export_keeps_an_existing_canonical_jsonl() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("existing.db");
        let run_id = Uuid::new_v4();
        create_legacy_log_db(&db_path, run_id, &["legacy"]).await;
        let runs_dir = temp_dir.path().join("logs").join("runs");
        tokio::fs::create_dir_all(&runs_dir).await.unwrap();
        let log_path = runs_dir.join(format!("{run_id}.jsonl"));
        tokio::fs::write(&log_path, "canonical\n").await.unwrap();

        DBService::new_with_path(&db_path).await.unwrap();

        assert_eq!(
            tokio::fs::read_to_string(log_path).await.unwrap(),
            "canonical\n"
        );
    }

    #[tokio::test]
    async fn legacy_log_table_survives_when_jsonl_export_fails() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("failed.db");
        let run_id = Uuid::new_v4();
        create_legacy_log_db(&db_path, run_id, &["legacy"]).await;
        tokio::fs::write(temp_dir.path().join("logs"), "not a directory")
            .await
            .unwrap();

        assert!(DBService::new_with_path(&db_path).await.is_err());

        let options = SqliteConnectOptions::new().filename(&db_path);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_run_logs")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn test_global_template_uniqueness() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let db = DBService::new_with_path(&db_path).await.unwrap();

        // Insert first global template
        sqlx::query(
            "INSERT INTO task_templates (id, project_id, template_name, title)
             VALUES (randomblob(16), NULL, 'daily-standup', 'Daily Standup')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        // Try to insert duplicate global template - should fail
        let result = sqlx::query(
            "INSERT INTO task_templates (id, project_id, template_name, title)
             VALUES (randomblob(16), NULL, 'daily-standup', 'Another Standup')",
        )
        .execute(db.pool())
        .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_project_template_uniqueness() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let db = DBService::new_with_path(&db_path).await.unwrap();

        // Create a project first
        let project_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        sqlx::query(
            "INSERT INTO project_records (id, name, git_repo_path)
             VALUES (?, 'test-project', '/tmp/test')",
        )
        .bind(&project_id)
        .execute(db.pool())
        .await
        .unwrap();

        // Insert first project template
        sqlx::query(
            "INSERT INTO task_templates (id, project_id, template_name, title)
             VALUES (randomblob(16), ?, 'code-review', 'Code Review')",
        )
        .bind(&project_id)
        .execute(db.pool())
        .await
        .unwrap();

        // Try to insert duplicate project template - should fail
        let result = sqlx::query(
            "INSERT INTO task_templates (id, project_id, template_name, title)
             VALUES (randomblob(16), ?, 'code-review', 'Another Review')",
        )
        .bind(&project_id)
        .execute(db.pool())
        .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_database_keeps_its_id_and_shares_it_with_no_other() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("one.sqlite");
        let db = DBService::new_with_path(&path).await.unwrap();
        let id = db.database_id().await.unwrap();
        assert!(!id.is_empty());
        assert_eq!(db.database_id().await.unwrap(), id);
        drop(db);

        let reopened = DBService::new_with_path(&path).await.unwrap();
        assert_eq!(reopened.database_id().await.unwrap(), id);

        let other = DBService::new_with_path(temp_dir.path().join("two.sqlite"))
            .await
            .unwrap();
        assert_ne!(other.database_id().await.unwrap(), id);
    }

    #[tokio::test]
    async fn reclaim_space_runs_when_freelist_is_large() {
        let temp_dir = tempfile::tempdir().unwrap();
        let db_path = temp_dir.path().join("reclaim.db");
        let db = DBService::new_with_path(&db_path).await.unwrap();

        sqlx::query("CREATE TABLE reclaim_test (payload BLOB NOT NULL)")
            .execute(db.pool())
            .await
            .unwrap();

        for _ in 0..700 {
            sqlx::query("INSERT INTO reclaim_test (payload) VALUES (zeroblob(16384))")
                .execute(db.pool())
                .await
                .unwrap();
        }

        sqlx::query("DELETE FROM reclaim_test")
            .execute(db.pool())
            .await
            .unwrap();

        let reclaimed = db.reclaim_space_if_needed().await.unwrap();
        assert!(reclaimed);
    }
}
