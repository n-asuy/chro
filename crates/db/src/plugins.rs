//! Grants are append-only. Observing a different revision revokes the active
//! grant even if the old files later reappear.
pub use domain_rules::{approval_rules, plugins as manifest};
use serde_json::Value;
pub use server_contract::RuleMatch;
use sqlx::{types::Json, Error, SqlitePool};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub struct State {
    pub enabled: bool,
    pub trusted: bool,
    pub settings: Json<BTreeMap<String, Value>>,
    pub secret_masks: Json<BTreeMap<String, String>>,
    pub approved_sha256: Option<String>,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub last_error: Option<String>,
}
pub struct Ledger<'a> {
    pool: &'a SqlitePool,
    project: Uuid,
}
impl<'a> Ledger<'a> {
    pub fn new(pool: &'a SqlitePool, project: Uuid) -> Self {
        Self { pool, project }
    }
    pub async fn known(&self) -> Result<Vec<String>, Error> {
        sqlx::query_scalar("SELECT plugin FROM plugins WHERE project_id=? AND sha256!=''")
            .bind(self.project)
            .fetch_all(self.pool)
            .await
    }
    pub async fn observe(
        &self,
        name: &str,
        hash: &str,
        error: Option<&str>,
    ) -> Result<State, Error> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO plugins(project_id, plugin, sha256, last_error) VALUES (?, ?, ?, ?)
             ON CONFLICT(project_id, plugin) DO UPDATE SET
                enabled = 0, sha256 = excluded.sha256, last_error = excluded.last_error,
                settings = '{}', secret_masks = '{}'
             WHERE plugins.sha256 != excluded.sha256 OR excluded.last_error IS NOT NULL",
        )
        .bind(self.project)
        .bind(name)
        .bind(hash)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE trust_grants SET revoked_at = CURRENT_TIMESTAMP,
                last_error = COALESCE(?, last_error)
             WHERE project_id = ? AND plugin = ? AND revoked_at IS NULL
                AND (sha256 != ? OR ? IS NOT NULL)",
        )
        .bind(error)
        .bind(self.project)
        .bind(name)
        .bind(hash)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        let state = sqlx::query_as(
            "SELECT p.*,g.sha256 AS approved_sha256,g.approved_by,g.approved_at,
                    COALESCE(g.revoked_at IS NULL AND g.sha256=p.sha256,0) AS trusted
             FROM plugins p LEFT JOIN trust_grants g USING(project_id,plugin)
             WHERE project_id=? AND plugin=? ORDER BY g.id DESC LIMIT 1",
        )
        .bind(self.project)
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(state)
    }
    pub async fn trust(&self, name: &str, hash: &str) -> Result<bool, Error> {
        let result = sqlx::query(
            "INSERT OR IGNORE INTO trust_grants(project_id, plugin, sha256, approved_by)
             SELECT project_id, plugin, sha256, 'owner' FROM plugins
             WHERE project_id = ? AND plugin = ? AND sha256 = ? AND sha256 != ''
                AND last_error IS NULL",
        )
        .bind(self.project)
        .bind(name)
        .bind(hash)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
    pub async fn enable(&self, name: &str, hash: &str, enabled: bool) -> Result<bool, Error> {
        let result = sqlx::query(
            "UPDATE plugins SET enabled = ?, last_error = NULL
             WHERE project_id = ? AND plugin = ? AND sha256 = ? AND EXISTS
                (SELECT 1 FROM trust_grants g WHERE g.project_id = plugins.project_id
                 AND g.plugin = plugins.plugin AND g.sha256 = plugins.sha256 AND revoked_at IS NULL)",
        )
        .bind(enabled)
        .bind(self.project)
        .bind(name)
        .bind(hash)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
    pub async fn configure(
        &self,
        name: &str,
        hash: &str,
        settings: &BTreeMap<String, Value>,
        masks: &BTreeMap<String, String>,
        ready: bool,
    ) -> Result<bool, Error> {
        let result = sqlx::query(
            "UPDATE plugins SET settings = ?, secret_masks = ?, enabled = enabled AND ?, last_error = NULL
             WHERE project_id = ? AND plugin = ? AND sha256 = ? AND EXISTS
                (SELECT 1 FROM trust_grants g WHERE g.project_id = plugins.project_id
                 AND g.plugin = plugins.plugin AND g.sha256 = plugins.sha256 AND revoked_at IS NULL)",
        )
        .bind(Json(settings))
        .bind(Json(masks))
        .bind(ready)
        .bind(self.project)
        .bind(name)
        .bind(hash)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
    pub async fn error(&self, name: &str, hash: &str, message: &'static str) -> Result<(), Error> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        for query in [
            "UPDATE plugins SET last_error=? WHERE project_id=? AND plugin=? AND sha256=?",
            "UPDATE trust_grants SET last_error=? WHERE project_id=? AND plugin=? AND sha256=? AND revoked_at IS NULL",
        ] {
            sqlx::query(query)
                .bind(message)
                .bind(self.project)
                .bind(name)
                .bind(hash)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn revision_change_requires_new_grant_even_after_revert() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::DBService::new_with_path(dir.path().join("plugins.db"))
            .await
            .unwrap();
        let pool = db.pool();
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO project_records (id,name,git_repo_path) VALUES (?,'example','/tmp/example')").bind(id).execute(pool).await.unwrap();
        let ledger = Ledger::new(pool, id);
        let name = "repo.guard";
        ledger.observe(name, "one", None).await.unwrap();
        assert!(!ledger.trust(name, "stale").await.unwrap());
        assert!(ledger.trust(name, "one").await.unwrap());
        assert!(ledger.enable(name, "one", true).await.unwrap());
        assert!(ledger.observe(name, "one", None).await.unwrap().enabled);
        for hash in ["two", "one"] {
            let row = ledger.observe(name, hash, None).await.unwrap();
            assert!(!row.enabled && !row.trusted);
            assert_eq!(row.approved_sha256.as_deref(), Some("one"));
            assert!(!ledger.enable(name, hash, true).await.unwrap());
        }
    }
}
