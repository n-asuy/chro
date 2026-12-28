use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Pool, Sqlite};
use uuid::Uuid;

/// When a finished run of an automation is delivered to the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum AutomationNotify {
    /// Runs that reported something, and failed runs.
    Reported,
    /// Every run that started an agent turn.
    Always,
    /// Failed runs only.
    Failed,
    /// Nothing reaches the inbox.
    Never,
}

/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum AutomationTrigger {
    Schedule,
    Manual,
}

/// What came of one occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum AutomationOutcome {
    /// The agent's turn is in flight.
    Running,
    /// The turn finished with a reply worth reading.
    Reported,
    /// The turn finished and the agent said there was nothing to report.
    NoReport,
    /// The turn failed or was stopped, or could not start.
    Failed,
    /// The precheck command did not exit 0.
    SkippedPrecheck,
    /// The occurrence was more than the grace period late.
    SkippedMissed,
    /// The previous run was still in flight.
    SkippedOverlap,
}

impl AutomationOutcome {
    pub fn is_final(self) -> bool {
        self != Self::Running
    }

    /// Whether a run with this outcome is delivered under `notify`.
    pub fn reaches_inbox(self, notify: AutomationNotify) -> bool {
        match notify {
            AutomationNotify::Never => false,
            AutomationNotify::Failed => self == Self::Failed,
            AutomationNotify::Reported => matches!(self, Self::Reported | Self::Failed),
            AutomationNotify::Always => {
                matches!(self, Self::Reported | Self::NoReport | Self::Failed)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Automation {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub prompt: String,
    pub rrule: String,
    pub dtstart: DateTime<Utc>,
    pub timezone: String,
    /// ExecutorProfileId as JSON, owned by the runtime.
    pub executor_profile: Option<String>,
    pub use_worktree: bool,
    pub reuse_session: bool,
    pub session_id: Option<Uuid>,
    pub precheck_command: Option<String>,
    pub precheck_timeout_secs: i64,
    pub notify: AutomationNotify,
    pub missed_run_grace_minutes: i64,
    pub enabled: bool,
    pub completed: bool,
    pub next_run_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Automation {
    pub async fn insert(&self, pool: &Pool<Sqlite>) -> Result<(), sqlx::Error> {
        self.insert_configured(pool, None).await
    }

    pub async fn insert_configured(
        &self,
        pool: &Pool<Sqlite>,
        intake: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO automations (id, project_id, name, prompt, rrule, dtstart, timezone, \
                 executor_profile, use_worktree, reuse_session, session_id, precheck_command, \
                 precheck_timeout_secs, notify, missed_run_grace_minutes, enabled, completed, \
                 next_run_at, created_at, updated_at, intake) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(self.project_id)
        .bind(&self.name)
        .bind(&self.prompt)
        .bind(&self.rrule)
        .bind(self.dtstart)
        .bind(&self.timezone)
        .bind(&self.executor_profile)
        .bind(self.use_worktree)
        .bind(self.reuse_session)
        .bind(self.session_id)
        .bind(&self.precheck_command)
        .bind(self.precheck_timeout_secs)
        .bind(self.notify)
        .bind(self.missed_run_grace_minutes)
        .bind(self.enabled)
        .bind(self.completed)
        .bind(self.next_run_at)
        .bind(self.created_at)
        .bind(self.updated_at)
        .bind(intake)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Write back what people edit; `updated_at` is set to now. Leaves the
    /// scheduler's columns (`next_run_at`, `completed`, `session_id`) alone:
    /// see [`Self::reschedule`], [`Self::claim`] and [`Self::bind_session`].
    pub async fn save(&mut self, pool: &Pool<Sqlite>) -> Result<(), sqlx::Error> {
        self.save_configured(pool, None, false).await
    }

    /// Update the definition and its scheduler state in one statement. An
    /// omitted configuration preserves any external trigger.
    pub async fn save_configured(
        &mut self,
        pool: &Pool<Sqlite>,
        intake: Option<&str>,
        reset_clock: bool,
    ) -> Result<(), sqlx::Error> {
        let previous = self.updated_at;
        self.updated_at = Utc::now();
        if sqlx::query(
            "UPDATE automations SET name = ?, prompt = ?, rrule = ?, dtstart = ?, timezone = ?, \
                 executor_profile = ?, use_worktree = ?, reuse_session = ?, \
                 precheck_command = ?, precheck_timeout_secs = ?, notify = ?, \
                 missed_run_grace_minutes = ?, enabled = ?, updated_at = ?, intake = NULLIF(COALESCE(?, intake), '{}'), \
                 next_run_at = CASE WHEN ? THEN ? ELSE next_run_at END, \
                 completed = CASE WHEN ? THEN 0 ELSE completed END, \
                 session_id = CASE WHEN ? THEN NULL ELSE session_id END \
             WHERE id = ? AND updated_at = ?",
        )
        .bind(&self.name)
        .bind(&self.prompt)
        .bind(&self.rrule)
        .bind(self.dtstart)
        .bind(&self.timezone)
        .bind(&self.executor_profile)
        .bind(self.use_worktree)
        .bind(self.reuse_session)
        .bind(&self.precheck_command)
        .bind(self.precheck_timeout_secs)
        .bind(self.notify)
        .bind(self.missed_run_grace_minutes)
        .bind(self.enabled)
        .bind(self.updated_at)
        .bind(intake)
        .bind(reset_clock)
        .bind(self.next_run_at)
        .bind(reset_clock)
        .bind(intake.is_some())
        .bind(self.id)
        .bind(previous)
        .execute(pool)
        .await?.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    /// Set the next occurrence after the schedule itself changed.
    pub async fn reschedule(
        pool: &Pool<Sqlite>,
        id: Uuid,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE automations SET next_run_at = ?, completed = 0 WHERE id = ?")
            .bind(next_run_at)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Take the occurrence at `due` and move on to `next` (`None` completes
    /// the automation). `false` when it is no longer there to take: paused,
    /// rescheduled, deleted, or taken already.
    pub async fn claim(
        pool: &Pool<Sqlite>,
        id: Uuid,
        due: DateTime<Utc>,
        next: Option<DateTime<Utc>>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE automations SET next_run_at = ?, completed = ? \
             WHERE id = ? AND enabled = 1 AND completed = 0 AND next_run_at = ?",
        )
        .bind(next)
        .bind(next.is_none())
        .bind(id)
        .bind(due)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Make `session_id` the session the automation continues.
    pub async fn bind_session(
        pool: &Pool<Sqlite>,
        id: Uuid,
        session_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE automations SET session_id = ? WHERE id = ?")
            .bind(session_id)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn get(pool: &Pool<Sqlite>, id: Uuid) -> Result<Self, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM automations WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
    }

    pub async fn find(pool: &Pool<Sqlite>, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM automations WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
    }

    /// Every automation, oldest first.
    pub async fn list(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM automations ORDER BY created_at, rowid")
            .fetch_all(pool)
            .await
    }

    /// Enabled, unfinished automations with a next occurrence. The caller
    /// compares `next_run_at` with the clock: SQLite text times written by
    /// `datetime()` and by chrono do not sort together.
    pub async fn list_scheduled(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM automations \
             WHERE enabled = 1 AND completed = 0 AND next_run_at IS NOT NULL",
        )
        .fetch_all(pool)
        .await
    }

    /// Delete the automation and, with it, its run history. The sessions it
    /// ran in stay.
    pub async fn delete(pool: &Pool<Sqlite>, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM automations WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AutomationRun {
    pub id: Uuid,
    pub automation_id: Uuid,
    pub scheduled_for: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub trigger: AutomationTrigger,
    #[sqlx(json(nullable))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<server_contract::AutomationOrigin>,
    pub outcome: AutomationOutcome,
    pub session_id: Option<Uuid>,
    pub task_run_id: Option<Uuid>,
    pub detail: Option<String>,
    pub read_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl AutomationRun {
    pub fn new(
        automation_id: Uuid,
        scheduled_for: DateTime<Utc>,
        trigger: AutomationTrigger,
        outcome: AutomationOutcome,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            automation_id,
            scheduled_for,
            started_at: None,
            finished_at: outcome.is_final().then_some(now),
            trigger,
            external: None,
            outcome,
            session_id: None,
            task_run_id: None,
            detail: None,
            read_at: None,
            created_at: now,
        }
    }

    pub async fn insert(&self, pool: &Pool<Sqlite>) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO automation_runs (id, automation_id, scheduled_for, started_at, \
                 finished_at, trigger, outcome, session_id, task_run_id, detail, read_at, \
                 created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(self.automation_id)
        .bind(self.scheduled_for)
        .bind(self.started_at)
        .bind(self.finished_at)
        .bind(self.trigger)
        .bind(self.outcome)
        .bind(self.session_id)
        .bind(self.task_run_id)
        .bind(&self.detail)
        .bind(self.read_at)
        .bind(self.created_at)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Insert this running row unless the automation already has one, in one
    /// statement: the clock and a person can start the same automation at the
    /// same moment.
    pub async fn insert_unless_running(&self, pool: &Pool<Sqlite>) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO automation_runs (id, automation_id, scheduled_for, trigger, outcome, \
                 created_at) \
             SELECT ?, ?, ?, ?, ?, ? WHERE NOT EXISTS ( \
                 SELECT 1 FROM automation_runs WHERE automation_id = ? AND outcome = 'running')",
        )
        .bind(self.id)
        .bind(self.automation_id)
        .bind(self.scheduled_for)
        .bind(self.trigger)
        .bind(self.outcome)
        .bind(self.created_at)
        .bind(self.automation_id)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Record that the run's turn started in `session_id`.
    pub async fn mark_started(
        pool: &Pool<Sqlite>,
        id: Uuid,
        session_id: Uuid,
        task_run_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE automation_runs SET session_id = ?, task_run_id = ?, started_at = ? \
             WHERE id = ?",
        )
        .bind(session_id)
        .bind(task_run_id)
        .bind(Utc::now())
        .bind(id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Settle a running run. Returns `false` when it was already settled, so
    /// a repeated finalizer never changes a recorded outcome.
    pub async fn finish(
        pool: &Pool<Sqlite>,
        id: Uuid,
        outcome: AutomationOutcome,
        detail: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE automation_runs SET outcome = ?, detail = ?, finished_at = ? \
             WHERE id = ? AND outcome = 'running'",
        )
        .bind(outcome)
        .bind(detail)
        .bind(Utc::now())
        .bind(id)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn find_by_task_run(
        pool: &Pool<Sqlite>,
        task_run_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM automation_runs WHERE task_run_id = ?")
            .bind(task_run_id)
            .fetch_optional(pool)
            .await
    }

    /// The automation's runs, newest first.
    pub async fn list_by_automation(
        pool: &Pool<Sqlite>,
        automation_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM automation_runs WHERE automation_id = ? \
             ORDER BY created_at DESC, rowid DESC LIMIT ?",
        )
        .bind(automation_id)
        .bind(limit)
        .fetch_all(pool)
        .await
    }

    /// Every run, newest first. Small: one row per occurrence.
    pub async fn list_all(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>(
            "SELECT * FROM automation_runs ORDER BY created_at DESC, rowid DESC",
        )
        .fetch_all(pool)
        .await
    }

    pub async fn mark_all_read(
        pool: &Pool<Sqlite>,
        automation_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE automation_runs SET read_at = ? WHERE automation_id = ? AND read_at IS NULL",
        )
        .bind(Utc::now())
        .bind(automation_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Runs not settled yet.
    pub async fn list_running(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM automation_runs WHERE outcome = 'running'")
            .fetch_all(pool)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn migrated_pool() -> Pool<Sqlite> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn automation(project_id: Uuid) -> Automation {
        let now = Utc::now();
        Automation {
            id: Uuid::new_v4(),
            project_id,
            name: "deps".into(),
            prompt: "check deps".into(),
            rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
            dtstart: now,
            timezone: "Asia/Tokyo".into(),
            executor_profile: None,
            use_worktree: true,
            reuse_session: true,
            session_id: None,
            precheck_command: None,
            precheck_timeout_secs: 60,
            notify: AutomationNotify::Reported,
            missed_run_grace_minutes: 720,
            enabled: true,
            completed: false,
            next_run_at: Some(now),
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn an_automation_round_trips_and_its_run_settles_once() {
        let pool = migrated_pool().await;
        let project = crate::models::ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        let mut saved = automation(project.id);
        saved.insert(&pool).await.unwrap();
        saved.enabled = false;
        saved.notify = AutomationNotify::Failed;
        saved.save(&pool).await.unwrap();
        let loaded = Automation::get(&pool, saved.id).await.unwrap();
        assert!(!loaded.enabled);
        assert_eq!(loaded.notify, AutomationNotify::Failed);
        assert!(Automation::list_scheduled(&pool).await.unwrap().is_empty());

        let run = AutomationRun::new(
            saved.id,
            Utc::now(),
            AutomationTrigger::Schedule,
            AutomationOutcome::Running,
        );
        run.insert(&pool).await.unwrap();
        let second = AutomationRun::new(
            saved.id,
            Utc::now(),
            AutomationTrigger::Manual,
            AutomationOutcome::Running,
        );
        assert!(!second.insert_unless_running(&pool).await.unwrap());
        assert!(
            AutomationRun::finish(&pool, run.id, AutomationOutcome::NoReport, None)
                .await
                .unwrap()
        );
        assert!(
            !AutomationRun::finish(&pool, run.id, AutomationOutcome::Failed, Some("late"))
                .await
                .unwrap()
        );
        let runs = AutomationRun::list_by_automation(&pool, saved.id, 10)
            .await
            .unwrap();
        assert_eq!(runs[0].outcome, AutomationOutcome::NoReport);
        assert!(runs[0].finished_at.is_some());

        assert!(Automation::delete(&pool, saved.id).await.unwrap());
        assert!(AutomationRun::list_all(&pool).await.unwrap().is_empty());
    }

    #[test]
    fn inbox_delivery_follows_the_notify_setting() {
        use AutomationNotify as N;
        use AutomationOutcome as O;
        assert!(O::Reported.reaches_inbox(N::Reported));
        assert!(O::Failed.reaches_inbox(N::Reported));
        assert!(!O::NoReport.reaches_inbox(N::Reported));
        assert!(!O::SkippedPrecheck.reaches_inbox(N::Always));
        assert!(O::NoReport.reaches_inbox(N::Always));
        assert!(!O::Reported.reaches_inbox(N::Failed));
        assert!(!O::Failed.reaches_inbox(N::Never));
    }
}
