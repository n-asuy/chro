//! Where each session runs its turns: this computer, Cloud, or a remote host.
//! A session chooses when its first turn starts; a cloud session also keeps
//! the machine it last ran on.
use server_contract::{ExecutionLocation, RemoteHostId};
use sqlx::{Executor, Pool, Sqlite};
use uuid::Uuid;

pub struct SessionLocation;

/// The stored form: the kind, and the host's id for a host.
fn columns(location: ExecutionLocation) -> (&'static str, Option<String>) {
    match location {
        ExecutionLocation::Computer => ("computer", None),
        ExecutionLocation::Cloud => ("cloud", None),
        ExecutionLocation::RemoteHost(id) => ("host", Some(id.to_string())),
    }
}

fn decode(kind: &str, host_id: Option<&str>) -> Result<ExecutionLocation, sqlx::Error> {
    let invalid = || {
        sqlx::Error::Decode(format!("invalid session location '{kind}' (host {host_id:?})").into())
    };
    match (kind, host_id) {
        ("computer", None) => Ok(ExecutionLocation::Computer),
        ("cloud", None) => Ok(ExecutionLocation::Cloud),
        ("host", Some(id)) => id
            .parse::<RemoteHostId>()
            .map(ExecutionLocation::RemoteHost)
            .map_err(|_| invalid()),
        _ => Err(invalid()),
    }
}

impl SessionLocation {
    /// Where the session runs; `None` before its first turn chose.
    pub async fn get(
        pool: &Pool<Sqlite>,
        task_id: Uuid,
    ) -> Result<Option<ExecutionLocation>, sqlx::Error> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT location, host_id FROM session_execution_locations WHERE task_id = ?",
        )
        .bind(task_id)
        .fetch_optional(pool)
        .await?;
        row.map(|(kind, host)| decode(&kind, host.as_deref()))
            .transpose()
    }

    /// Where the session of `run_id` runs.
    pub async fn of_run(
        pool: &Pool<Sqlite>,
        run_id: Uuid,
    ) -> Result<Option<ExecutionLocation>, sqlx::Error> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT l.location, l.host_id FROM session_execution_locations l
             JOIN task_runs r ON r.task_id = l.task_id WHERE r.id = ?",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
        row.map(|(kind, host)| decode(&kind, host.as_deref()))
            .transpose()
    }

    /// Records the session's first choice; a session that already chose keeps
    /// its location.
    pub async fn choose<'e, E>(
        executor: E,
        task_id: Uuid,
        location: ExecutionLocation,
    ) -> Result<(), sqlx::Error>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let (kind, host) = columns(location);
        sqlx::query(
            "INSERT OR IGNORE INTO session_execution_locations (task_id, location, host_id)
             VALUES (?, ?, ?)",
        )
        .bind(task_id)
        .bind(kind)
        .bind(host)
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Moves the session; its next turn runs at `location`.
    pub async fn set<'e, E>(
        executor: E,
        task_id: Uuid,
        location: ExecutionLocation,
    ) -> Result<(), sqlx::Error>
    where
        E: Executor<'e, Database = Sqlite>,
    {
        let (kind, host) = columns(location);
        sqlx::query(
            "INSERT INTO session_execution_locations (task_id, location, host_id) VALUES (?, ?, ?)
             ON CONFLICT(task_id) DO UPDATE SET location = excluded.location, host_id = excluded.host_id",
        )
        .bind(task_id)
        .bind(kind)
        .bind(host)
        .execute(executor)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProjectRecord, TaskRecord, TaskRun};
    use std::borrow::Cow;

    const REMOTE_HOST_MIGRATION: i64 = 20261205000001;

    async fn pool() -> Pool<Sqlite> {
        sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap()
    }

    async fn session(pool: &Pool<Sqlite>, name: &str) -> TaskRecord {
        let project = ProjectRecord::ensure_with_name_hint(pool, &format!("/tmp/{name}"), None)
            .await
            .unwrap()
            .project;
        let task = TaskRecord::new(project.id, name, None);
        task.insert(pool).await.unwrap();
        task
    }

    #[tokio::test]
    async fn the_migration_keeps_existing_sessions_where_they_ran() {
        let pool = pool().await;
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = Cow::Owned(
            before
                .migrations
                .iter()
                .filter(|migration| migration.version < REMOTE_HOST_MIGRATION)
                .cloned()
                .collect(),
        );
        before.run(&pool).await.unwrap();
        let here = session(&pool, "here").await;
        let cloud = session(&pool, "cloud").await;
        sqlx::query(
            "INSERT INTO session_execution_locations (task_id, location) VALUES (?, 'computer')",
        )
        .bind(here.id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO session_execution_locations (task_id, location, instance_id, endpoint)
             VALUES (?, 'cloud', 'i-1', 'https://i-1.example.test')",
        )
        .bind(cloud.id)
        .execute(&pool)
        .await
        .unwrap();

        sqlx::migrate!("./migrations").run(&pool).await.unwrap();

        assert_eq!(
            SessionLocation::get(&pool, here.id).await.unwrap(),
            Some(ExecutionLocation::Computer)
        );
        assert_eq!(
            SessionLocation::get(&pool, cloud.id).await.unwrap(),
            Some(ExecutionLocation::Cloud)
        );
        let machine: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT instance_id, endpoint FROM session_execution_locations WHERE task_id = ?",
        )
        .bind(cloud.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            machine,
            (Some("i-1".into()), Some("https://i-1.example.test".into()))
        );
    }

    #[tokio::test]
    async fn a_host_location_round_trips_and_needs_its_host() {
        let pool = pool().await;
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let task = session(&pool, "remote").await;
        let host = ExecutionLocation::RemoteHost(RemoteHostId(Uuid::from_u128(5)));
        SessionLocation::choose(&pool, task.id, host).await.unwrap();
        // The first choice holds.
        SessionLocation::choose(&pool, task.id, ExecutionLocation::Computer)
            .await
            .unwrap();
        assert_eq!(
            SessionLocation::get(&pool, task.id).await.unwrap(),
            Some(host)
        );
        let run = TaskRun::new_local(task.id, None);
        run.insert(&pool).await.unwrap();
        assert_eq!(
            SessionLocation::of_run(&pool, run.id).await.unwrap(),
            Some(host)
        );

        SessionLocation::set(&pool, task.id, ExecutionLocation::Cloud)
            .await
            .unwrap();
        assert_eq!(
            SessionLocation::get(&pool, task.id).await.unwrap(),
            Some(ExecutionLocation::Cloud)
        );
        let without_id = sqlx::query(
            "UPDATE session_execution_locations SET location = 'host' WHERE task_id = ?",
        )
        .bind(task.id)
        .execute(&pool)
        .await;
        assert!(without_id.is_err(), "a host location must name its host");
        assert_eq!(
            SessionLocation::get(&pool, Uuid::new_v4()).await.unwrap(),
            None
        );
    }
}
