//! Admission is serialized by SQLite, including concurrent connectors and
//! access decisions. Never hold the write lock while provisioning a worktree.
use std::sync::OnceLock;

use serde_json::{json, Value};
use server_contract::{AutomationOrigin, IntakeStatus};
use sqlx::types::Json;

use super::*;

/// The server owns the websocket transport. The runtime owns its lifetime.
pub type SlackConnector = fn(LocalRuntime, String) -> futures::future::BoxFuture<'static, ()>;
static SLACK: OnceLock<SlackConnector> = OnceLock::new();

pub fn install_slack_connector(connector: SlackConnector) {
    let _ = SLACK.set(connector);
}

// Credentials are scoped to this process profile. Subscribe before the first
// keychain read so rotation also interrupts an in-flight handshake or backoff.
static CHANGES: std::sync::LazyLock<tokio::sync::broadcast::Sender<(String, bool)>> =
    std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(64).0);

pub fn slack_credentials_changed(workspace: String, saved: bool) {
    let _ = CHANGES.send((workspace, saved));
}

async fn watch_slack(
    workspace: String,
    mut connect: impl FnMut() -> futures::future::BoxFuture<'static, ()>,
) {
    use tokio::sync::broadcast::error::RecvError;
    let mut changes = CHANGES.subscribe();
    let mut session = connect();
    loop {
        tokio::select! {
            biased;
            change = changes.recv() => match change {
                Ok((name, _)) if name != workspace => continue,
                Ok((_, false)) => session = Box::pin(std::future::pending()),
                Ok((_, true)) | Err(RecvError::Lagged(_)) => session = connect(),
                Err(RecvError::Closed) => return,
            },
            () = &mut session => return,
        }
    }
}

pub(super) fn validate(settings: &AutomationSettings) -> Result<(), RuntimeError> {
    let safety = &settings.safety;
    if !safety.require_approval_for_external_writes
        || safety.max_minutes == 0
        || safety.max_turns == 0
        || safety.hourly_limit == 0
    {
        return Err(invalid(
            "positive limits and external write approval are required",
        ));
    }
    let present = |s: &str| !s.trim().is_empty() && s.len() <= 256;
    let valid = match &settings.trigger {
        Trigger::Schedule => safety == &AutomationSafetyPolicy::default(),
        Trigger::SlackMention {
            workspace,
            channel,
            mention,
            ..
        } => present(workspace) && present(channel) && mention.as_deref().is_none_or(present),
        Trigger::LinearAssigned { team, assignee, .. } => present(team) && present(assignee),
        Trigger::GithubEvent { repository, .. } => present(repository),
        Trigger::Webhook {
            key_id,
            payload_pointer,
        } => present(key_id) && (payload_pointer.is_empty() || payload_pointer.starts_with('/')),
        trigger => trigger.as_plugin().is_some_and(|p| {
            p.plugin.split_once('.').is_some_and(|(source, id)| {
                matches!(source, "local" | "repo") && db::plugins::manifest::valid_id(id)
            }) && p.event.as_deref().is_none_or(present)
        }),
    };
    if !valid {
        return Err(invalid("invalid automation trigger or safety policy"));
    }
    Ok(())
}

pub use server_contract::AutomationEvent;

struct Delivery {
    id: String,
    author: String,
    channel: String,
    thread: Option<String>,
    reply_only: bool,
    data: Value,
}

impl AutomationService<'_> {
    pub async fn settings(&self, id: Uuid) -> Result<AutomationSettings, RuntimeError> {
        let config: Option<Json<AutomationSettings>> =
            sqlx::query_scalar("SELECT intake FROM automations WHERE id = ?")
                .bind(id)
                .fetch_one(self.pool())
                .await?;
        Ok(config.map(|c| c.0).unwrap_or_default())
    }

    pub(super) async fn settings_map(
        &self,
    ) -> Result<HashMap<Uuid, AutomationSettings>, RuntimeError> {
        let rows: Vec<(Uuid, Json<AutomationSettings>)> =
            sqlx::query_as("SELECT id, intake FROM automations WHERE intake IS NOT NULL")
                .fetch_all(self.pool())
                .await?;
        Ok(rows
            .into_iter()
            .map(|(id, config)| (id, config.0))
            .collect())
    }

    pub(super) async fn ensure_schedule(&self, id: Uuid) -> Result<(), RuntimeError> {
        if !self.settings(id).await?.trigger.is_schedule() {
            return Err(invalid("external automations require a matching event"));
        }
        Ok(())
    }

    pub(crate) async fn refresh_slack(
        &self,
        sockets: &mut HashMap<String, tokio::task::JoinHandle<()>>,
    ) -> Result<(), RuntimeError> {
        let Some(connect) = SLACK.get() else {
            return Ok(());
        };
        let workspaces: Vec<String> = sqlx::query_scalar("SELECT DISTINCT json_extract(intake,'$.trigger.workspace') FROM automations WHERE enabled AND json_extract(intake,'$.trigger.kind') = 'slack_mention'")
            .fetch_all(self.pool()).await?;
        sockets.retain(|key, handle| {
            if workspaces.contains(key) && !handle.is_finished() {
                return true;
            }
            handle.abort();
            false
        });
        for workspace in workspaces {
            sockets.entry(workspace.clone()).or_insert_with(|| {
                let runtime = self.runtime.clone();
                tokio::spawn(watch_slack(workspace.clone(), move || {
                    connect(runtime.clone(), workspace.clone())
                }))
            });
        }
        Ok(())
    }

    pub async fn issue_event(
        &self,
        id: Uuid,
        input: AutomationEvent,
    ) -> Result<AutomationRun, RuntimeError> {
        let a = self.get(id).await?;
        let settings = self.settings(id).await?;
        let (event_id, author, channel, data) = match (&settings.trigger, input) {
            (
                Trigger::LinearAssigned {
                    team,
                    assignee,
                    label,
                },
                AutomationEvent::LinearAssigned {
                    event_id,
                    author,
                    team: t,
                    assignee: user,
                    labels,
                    issue,
                },
            ) if team == &t
                && assignee == &user
                && label.as_ref().is_none_or(|l| labels.contains(l)) =>
            {
                (
                    event_id,
                    author,
                    t,
                    json!({"issue_key":issue["identifier"], "message":issue["title"],"issue":issue}),
                )
            }
            (
                Trigger::GithubEvent { repository, event },
                AutomationEvent::GithubEvent {
                    event_id,
                    author,
                    repository: repo,
                    event: kind,
                    pr,
                    check,
                },
            ) if repository == &repo && event == &kind => (
                event_id,
                author,
                repo,
                json!({"message":pr["title"],"pr":pr,"check":check}),
            ),
            _ => return Err(invalid("event does not match the automation")),
        };
        self.receive(
            &a,
            settings,
            Delivery {
                id: event_id,
                author,
                channel,
                thread: None,
                reply_only: false,
                data,
            },
        )
        .await
    }

    /// Called only after verification of the raw body. Recheck the selected
    /// key to close the race with a configuration change during verification.
    pub async fn verified_webhook(
        &self,
        id: Uuid,
        key: &str,
        delivery_id: String,
        body: Value,
    ) -> Result<AutomationRun, RuntimeError> {
        let a = self.get(id).await?;
        let settings = self.settings(id).await?;
        let Trigger::Webhook {
            key_id,
            payload_pointer,
        } = &settings.trigger
        else {
            return Err(invalid("not a webhook"));
        };
        if key_id != key {
            return Err(invalid("webhook key changed"));
        }
        let payload = body
            .pointer(payload_pointer)
            .ok_or_else(|| invalid("payload pointer did not match"))?;
        let author = body["sender"]["login"]
            .as_str()
            .or_else(|| body["author"].as_str())
            .unwrap_or(key)
            .to_owned();
        let data = json!({"message":payload["message"],"issue_key":payload["issue_key"],"payload":payload});
        self.receive(
            &a,
            settings,
            Delivery {
                id: delivery_id,
                author,
                channel: key.into(),
                thread: None,
                reply_only: false,
                data,
            },
        )
        .await
    }

    pub async fn plugin_project(&self, id: Uuid) -> Result<Uuid, RuntimeError> {
        Ok(self.get(id).await?.project_id)
    }
    pub async fn verified_plugin(
        &self,
        id: Uuid,
        expected: &Trigger,
        hook: &server_contract::plugins::Webhook,
        digest: String,
        body: Value,
    ) -> Result<AutomationRun, RuntimeError> {
        let a = self.get(id).await?;
        let settings = self.settings(id).await?;
        let selected = settings
            .trigger
            .as_plugin()
            .filter(|_| settings.trigger == *expected)
            .ok_or_else(|| invalid("connector changed"))?;
        let event = body
            .pointer(&hook.event)
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("event missing"))?;
        if !hook.accept.iter().any(|a| a == event)
            || selected.event.as_deref().is_some_and(|s| s != event)
        {
            return Err(invalid("event not accepted"));
        }
        let mut data = json!({});
        let mut size = 0;
        for (name, pointer) in &hook.vars {
            let value = body.pointer(pointer).unwrap_or(&Value::Null);
            size += value.to_string().len();
            if size > 128 * 1024 {
                return Err(invalid("plugin data too large"));
            }
            let mut target = &mut data;
            for key in name.split('.') {
                target = &mut target[key];
            }
            *target = value.clone();
        }
        self.receive(
            &a,
            settings,
            Delivery {
                id: digest,
                author: selected.plugin,
                channel: event.into(),
                thread: None,
                reply_only: false,
                data,
            },
        )
        .await
    }

    pub async fn slack_event(
        &self,
        workspace: &str,
        payload: &Value,
    ) -> Result<Vec<AutomationRun>, RuntimeError> {
        let event = &payload["event"];
        let Some(kind @ ("app_mention" | "message")) = event["type"].as_str() else {
            return Ok(vec![]);
        };
        if payload["team_id"] != workspace
            || !event["bot_id"].is_null()
            || !event["subtype"].is_null()
        {
            return Ok(vec![]);
        }
        let (Some(author), Some(channel), Some(text), Some(ts), Some(event_id)) = (
            event["user"].as_str(),
            event["channel"].as_str(),
            event["text"].as_str(),
            event["ts"].as_str(),
            payload["event_id"].as_str(),
        ) else {
            return Err(invalid("incomplete Slack event"));
        };
        let root = event["thread_ts"].as_str().unwrap_or(ts);
        let mut runs = vec![];
        for (id, config) in self.settings_map().await? {
            let Trigger::SlackMention {
                workspace: team,
                channel: target,
                mention,
                continue_thread,
            } = &config.trigger
            else {
                continue;
            };
            if team != workspace || target != channel {
                continue;
            }
            let reply_only = kind == "message";
            if reply_only {
                if !continue_thread || root == ts {
                    continue;
                }
            } else if mention.as_ref().is_some_and(|m| !text.contains(m)) {
                continue;
            }
            let a = self.get(id).await?;
            if !a.enabled {
                continue;
            }
            let thread = continue_thread.then(|| format!("{workspace}/{channel}/{root}"));
            if reply_only && self.thread_session(id, thread.as_deref()).await?.is_none() {
                continue;
            }
            let data = json!({"message":text, "thread_url":format!("https://slack.com/archives/{channel}/p{}",root.replace('.', ""))});
            let delivery = Delivery {
                id: event_id.to_owned(),
                author: author.into(),
                channel: channel.into(),
                thread,
                reply_only,
                data,
            };
            runs.push(self.receive(&a, config, delivery).await?);
        }
        Ok(runs)
    }

    async fn thread_session(
        &self,
        id: Uuid,
        key: Option<&str>,
    ) -> Result<Option<Uuid>, RuntimeError> {
        let Some(key) = key else {
            return Ok(None);
        };
        Ok(sqlx::query_scalar("SELECT session_id FROM automation_runs WHERE automation_id=? AND thread_key=? AND session_id IS NOT NULL ORDER BY rowid DESC LIMIT 1")
            .bind(id).bind(key).fetch_optional(self.pool()).await?)
    }

    async fn receive(
        &self,
        a: &Automation,
        settings: AutomationSettings,
        mut delivery: Delivery,
    ) -> Result<AutomationRun, RuntimeError> {
        validate(&settings)?;
        if !a.enabled || delivery.id.trim().is_empty() || delivery.author.trim().is_empty() {
            return Err(invalid("disabled automation or missing delivery identity"));
        }
        let snapshot = serde_json::to_string(&settings).map_err(invalid)?;
        let policy = &settings.safety;
        let allowed = policy.allowed_senders.contains(&delivery.author);
        let origin = AutomationOrigin {
            author: delivery.author,
            channel: delivery.channel,
            thread_url: delivery.data["thread_url"]
                .as_str()
                .unwrap_or_default()
                .into(),
            trigger: settings.trigger,
            max_turns: policy.max_turns,
            max_minutes: policy.max_minutes,
            require_approval_for_external_writes: true,
            status: if allowed {
                IntakeStatus::Admitted
            } else {
                IntakeStatus::AccessPending
            },
        };
        delivery.data["author"] = json!(origin.author);
        delivery.data["channel"] = json!(origin.channel);
        let prompt = guard::expand(&a.prompt, &delivery.data)?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let existing: Option<AutomationRun> =
            sqlx::query_as("SELECT * FROM automation_runs WHERE automation_id=? AND delivery_id=?")
                .bind(a.id)
                .bind(&delivery.id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(run) = existing {
            return Ok(run);
        }
        let now = Utc::now();
        let id = Uuid::new_v4();
        // The checked legacy columns retain their two original trigger
        // categories (timer vs on demand). The snapshot identifies the source.
        let inserted = sqlx::query("INSERT INTO automation_runs
            (id,automation_id,scheduled_for,created_at,trigger,outcome,external,delivery_id,thread_key,pending_prompt,detail,finished_at)
            SELECT ?,id,?,?,'manual','reported',?,?,?,?,?,? FROM automations
            WHERE id=? AND enabled AND updated_at=? AND intake=?")
            .bind(id).bind(now).bind(now).bind(Json(&origin)).bind(delivery.id).bind(&delivery.thread)
            .bind(&prompt).bind("access pending").bind(now).bind(a.id).bind(a.updated_at).bind(snapshot)
            .execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(invalid("automation changed during admission"));
        }
        if allowed {
            Self::reserve(&mut tx, a.id, id, policy.hourly_limit).await?;
        }
        tx.commit().await?;
        self.launch(a, id, delivery.thread, delivery.reply_only, prompt)
            .await
    }

    async fn reserve(
        tx: &mut sqlx::SqliteConnection,
        automation: Uuid,
        id: Uuid,
        limit: u32,
    ) -> Result<(), RuntimeError> {
        let now = Utc::now().timestamp_millis();
        let used: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM automation_runs WHERE automation_id=? AND admitted_at > ?",
        )
        .bind(automation)
        .bind(now - 3_600_000)
        .fetch_one(&mut *tx)
        .await?;
        let allowed = used < i64::from(limit);
        sqlx::query(
            "UPDATE automation_runs SET admitted_at=?, external=json_set(external,'$.status',?),
            outcome=?,detail=?,finished_at=?,pending_prompt=NULL,read_at=NULL WHERE id=?",
        )
        .bind(allowed.then_some(now))
        .bind(if allowed { "admitted" } else { "rate_limited" })
        .bind(if allowed { "running" } else { "failed" })
        .bind((!allowed).then_some("hourly limit reached"))
        .bind((!allowed).then(Utc::now))
        .bind(id)
        .execute(tx)
        .await?;
        Ok(())
    }

    /// Owner-only, single-use approval. Never add the sender to the allowlist.
    pub async fn decide_access(
        &self,
        automation: Uuid,
        id: Uuid,
        approve: bool,
    ) -> Result<AutomationRun, RuntimeError> {
        let a = self.get(automation).await?;
        let settings = self.settings(automation).await?;
        let mut tx = self.pool().begin_with("BEGIN IMMEDIATE").await?;
        let (prompt,thread,Json(origin)): (String,Option<String>,Json<AutomationOrigin>) =
            sqlx::query_as("SELECT pending_prompt,thread_key,external FROM automation_runs WHERE id=? AND automation_id=? AND pending_prompt IS NOT NULL")
                .bind(id).bind(automation).fetch_one(&mut *tx).await?;
        if approve {
            let current: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM automations WHERE id=? AND enabled AND updated_at=?)",
            )
            .bind(automation)
            .bind(a.updated_at)
            .fetch_one(&mut *tx)
            .await?;
            if !current
                || settings.trigger != origin.trigger
                || settings.safety.max_minutes != origin.max_minutes
                || settings.safety.max_turns != origin.max_turns
            {
                return Err(invalid("automation disabled or changed"));
            }
            Self::reserve(&mut tx, automation, id, settings.safety.hourly_limit).await?;
        } else {
            sqlx::query("UPDATE automation_runs SET pending_prompt=NULL, detail='access denied', external=json_set(external,'$.status','denied'),read_at=? WHERE id=?")
                .bind(Utc::now()).bind(id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        self.launch(&a, id, thread, false, prompt).await
    }

    async fn launch(
        &self,
        a: &Automation,
        id: Uuid,
        thread: Option<String>,
        reply_only: bool,
        prompt: String,
    ) -> Result<AutomationRun, RuntimeError> {
        let mut run: AutomationRun = sqlx::query_as("SELECT * FROM automation_runs WHERE id=?")
            .bind(id)
            .fetch_one(self.pool())
            .await?;
        self.announce_change();
        if run.outcome.is_final() {
            return Ok(run);
        }
        let start = async {
            let session = match self.thread_session(a.id, thread.as_deref()).await? {
                Some(session) => TaskRecord::find_by_id(self.pool(), session).await?,
                None => None,
            };
            if reply_only && session.is_none() {
                return Err(invalid("Slack thread session gone"));
            }
            self.start_turn(a, session, prompt).await
        }
        .await;
        match start {
            Ok((session, turn)) => {
                let origin = run.external.as_ref().expect("external claim");
                self.watch(id, turn, origin);
                AutomationRun::mark_started(self.pool(), id, session, turn).await?;
                run.session_id = Some(session);
                run.task_run_id = Some(turn);
                run.started_at = Some(Utc::now());
                self.settle_run(turn).await?;
            }
            Err(error) => {
                run.outcome = AutomationOutcome::Failed;
                run.detail = Some(error.to_string());
                run.finished_at = Some(Utc::now());
                AutomationRun::finish(self.pool(), id, run.outcome, run.detail.as_deref()).await?;
            }
        }
        self.announce_change();
        Ok(run)
    }
}

#[cfg(test)]
mod connector_tests {
    use super::*;

    #[tokio::test]
    async fn rotation_interrupts_the_session_and_deletion_parks_it_until_saved() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let workspace = "rotation-test".to_owned();
        let task = tokio::spawn(watch_slack(workspace.clone(), move || {
            let (tx_done, rx_done) = tokio::sync::oneshot::channel::<()>();
            tx.send(rx_done).unwrap();
            Box::pin(async move {
                let _done = tx_done;
                std::future::pending().await
            })
        }));
        tokio::time::timeout(StdDuration::from_secs(2), async {
            let first = rx.recv().await.unwrap();
            slack_credentials_changed(workspace.clone(), true);
            first.await.unwrap_err();
            let second = rx.recv().await.unwrap();
            slack_credentials_changed(workspace.clone(), false);
            second.await.unwrap_err();
            assert!(rx.try_recv().is_err());
            slack_credentials_changed(workspace, true);
            assert!(rx.recv().await.is_some());
        })
        .await
        .unwrap();
        task.abort();
    }
}
