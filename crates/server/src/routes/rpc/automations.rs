//! Scheduled automations (docs/20261129_automations-design.md, section 11).

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::HeaderMap,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use local_runtime::automations::AutomationService;
use local_runtime::{
    credentials::{CredentialIdentity, CredentialStore, KeychainCredentials},
    LocalRuntime,
};
use serde_json::{json, Value};
use server_contract::{
    AutomationPatch, AutomationRun, AutomationTrigger, ConfiguredAutomation,
    ConfiguredAutomationDetail as AutomationDetail, ConfiguredAutomationList as AutomationList,
    ConfiguredAutomationView as AutomationView, CreateAutomationRequest as CreateAutomation,
    IntakeRun,
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    local_runtime::automations::install_slack_connector(slack_connector);
    Router::new()
        .merge(connections::router(std::sync::Arc::new(
            KeychainCredentials,
        )))
        .route("/automations/:id/plugin-webhook", post(plugin_webhook))
        .route(server_contract::AUTOMATION_WEBHOOK, post(webhook))
        .route(server_contract::AUTOMATION_EVENT, post(event))
        .route(server_contract::AUTOMATION_ACCESS, post(access))
        .route(
            server_contract::AUTOMATION_WRITE_APPROVAL,
            post(write_approval),
        )
        .route("/automations", get(list).post(create))
        .route("/automations/:id/run", post(run_now))
        .route("/automations/:id/read", post(mark_read))
}

async fn list(State(state): State<AppState>) -> Result<Json<AutomationList>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime()).list().await?,
    )?))
}

async fn create(
    State(state): State<AppState>,
    Json(mut body): Json<ConfiguredAutomation<CreateAutomation>>,
) -> Result<Json<AutomationView>, ApiError> {
    if !body.settings.trigger.is_schedule() {
        // Inert compatibility fields for clients that still require a schedule.
        if body.automation.schedule == server_contract::AutomationSchedule::Other(Value::Null) {
            body.automation.schedule = server_contract::AutomationSchedule::Daily {
                time: "00:00".into(),
            };
        }
        if body.automation.timezone.is_empty() {
            body.automation.timezone = "UTC".into();
        }
    }
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime())
            .create_configured(super::wire::request(body.automation)?, body.settings)
            .await?,
    )?))
}

async fn detail(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<AutomationDetail>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime()).detail(id).await?,
    )?))
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<AutomationPatch>,
) -> Result<Json<AutomationView>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime())
            .update_configured(
                id,
                super::wire::request(body.changes)?,
                body.trigger,
                body.safety,
            )
            .await?,
    )?))
}

async fn run_now(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<AutomationRun>, ApiError> {
    // The turn start writes several rows and spawns a process; finish it even
    // if the caller hangs up.
    let runtime = state.runtime().clone();
    let run = tokio::spawn(async move { AutomationService::new(&runtime).run_now(id).await })
        .await
        .map_err(|err| {
            ApiError::Runtime(local_runtime::RuntimeError::Other(anyhow::anyhow!(err)))
        })??;
    Ok(Json(super::wire::response(run)?))
}

async fn mark_read(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<AutomationView>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime())
            .mark_read(id)
            .await?,
    )?))
}

/// The caller is a write adapter; only the owner's answer on the existing
/// approvals topic authorizes this proposal. This endpoint runs no commands.
async fn write_approval(
    State(state): State<AppState>,
    Path(turn): Path<Uuid>,
    Json(proposal): Json<server_contract::AutomationWriteRequest>,
) -> Result<Json<server_contract::AutomationWriteDecision>, ApiError> {
    let approved = AutomationService::new(state.runtime())
        .approve_external_write(turn, proposal)
        .await?;
    Ok(Json(server_contract::AutomationWriteDecision { approved }))
}

async fn access(
    State(state): State<AppState>,
    Path((id, run)): Path<(Uuid, Uuid)>,
    Json(body): Json<server_contract::AutomationAccessDecision>,
) -> Result<Json<IntakeRun>, ApiError> {
    finish_delivery(async move {
        AutomationService::new(state.runtime())
            .decide_access(id, run, body.approve)
            .await
    })
    .await
}

async fn event(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<server_contract::AutomationEvent>,
) -> Result<Json<IntakeRun>, ApiError> {
    finish_delivery(async move {
        AutomationService::new(state.runtime())
            .issue_event(id, body)
            .await
    })
    .await
}

async fn finish_delivery(
    delivery: impl std::future::Future<Output = Result<db::models::AutomationRun, local_runtime::RuntimeError>>
        + Send
        + 'static,
) -> Result<Json<IntakeRun>, ApiError> {
    let run = tokio::spawn(delivery)
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))??;
    Ok(Json(super::wire::response(run)?))
}

const WEBHOOK_KEYS: &str = "chro-automation-webhook";
const SLACK_TOKENS: &str = "chro-automation-slack";

async fn secret(service: &'static str, account: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || {
        KeychainCredentials.load(&CredentialIdentity::current(service, account)?)
    })
    .await?
}

// Existing installations store just the app token. Keep reading those entries.
fn slack_tokens(
    workspace: &str,
    stored: String,
) -> anyhow::Result<server_contract::SaveAutomationSlackConnection> {
    if stored.starts_with("xapp-") {
        return Ok(server_contract::SaveAutomationSlackConnection {
            workspace: workspace.to_owned(),
            workspace_name: None,
            app_token: stored,
            bot_token: None,
        });
    }
    let tokens: server_contract::SaveAutomationSlackConnection = serde_json::from_str(&stored)?;
    anyhow::ensure!(tokens.workspace == workspace, "workspace mismatch");
    Ok(tokens)
}

fn missing(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<keyring::Error>(),
        Some(keyring::Error::NoEntry)
    )
}

mod connections {
    use super::*;
    use axum::{extract::rejection::JsonRejection, routing::delete, Extension};
    use chrono::{DateTime, Utc};
    use server_contract::{
        AutomationSlackConnection, AutomationWebhookKey, SaveAutomationSlackConnection,
        SaveAutomationWebhookKey,
    };
    use std::{
        collections::{BTreeSet, HashMap},
        sync::{Arc, Mutex},
    };

    type Store = Arc<dyn CredentialStore>;

    pub(super) fn router(store: Store) -> Router<AppState> {
        Router::new()
            .route("/automations/:id", get(detail).patch(update).delete(remove))
            .route("/automation-slack-connections", get(slack).put(save_slack))
            .route(
                "/automation-slack-connections/:workspace",
                delete(delete_slack),
            )
            .route("/automation-webhook-keys", get(webhooks).put(save_webhook))
            .route("/automation-webhook-keys/:key_id", delete(delete_webhook))
            .layer(Extension(store))
    }

    async fn remove(
        State(state): State<AppState>,
        Extension(store): Extension<Store>,
        Path(id): Path<Uuid>,
    ) -> Result<StatusCode, ApiError> {
        let service = AutomationService::new(state.runtime());
        let settings = service.settings(id).await;
        service.delete(id).await?;
        // A failed lookup must never turn a successful deletion into an error
        // or cause us to discard a potentially shared key.
        if let Ok(AutomationTrigger::Webhook { key_id, .. }) = settings.map(|s| s.trigger) {
            if key_id.starts_with("hook-") {
                let used = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM automations
                     WHERE json_extract(intake,'$.trigger.kind') = 'webhook'
                     AND json_extract(intake,'$.trigger.key_id') = ?)",
                )
                .bind(&key_id)
                .fetch_one(state.runtime().db().pool())
                .await;
                if matches!(used, Ok(false)) {
                    let _ = change(store, WEBHOOK_KEYS, key_id, None).await;
                }
            }
        }
        Ok(StatusCode::NO_CONTENT)
    }

    fn invalid() -> ApiError {
        ApiError::BadRequest("invalid automation credential or identifier".into())
    }

    fn validate_id(id: &str) -> Result<(), ApiError> {
        if id.is_empty()
            || id.len() > 256
            || matches!(id, "." | "..")
            || id.contains("xapp-")
            || id.contains("xoxb-")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn token(value: &str, prefix: &str) -> bool {
        value.len() <= 4096
            && value.strip_prefix(prefix).is_some_and(|rest| {
                rest.bytes().any(|b| b.is_ascii_alphanumeric())
                    && rest
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
    }

    fn optional(
        store: &dyn CredentialStore,
        id: &CredentialIdentity,
    ) -> anyhow::Result<Option<String>> {
        match store.load(id) {
            Ok(value) => Ok(Some(value)),
            Err(err) if missing(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    // CredentialStore cannot enumerate accounts. Serialize index changes with
    // their keychain operations, including when the HTTP request is cancelled.
    async fn indexed<T: Send + 'static>(
        store: Store,
        service: &'static str,
        action: impl FnOnce(&dyn CredentialStore, &CredentialIdentity, BTreeSet<String>) -> anyhow::Result<T>
            + Send
            + 'static,
    ) -> Result<T, ApiError> {
        static LOCK: Mutex<()> = Mutex::new(());
        let failed = || ApiError::Internal("automation credential operation failed".into());
        tokio::task::spawn_blocking(move || {
            let _guard = LOCK
                .lock()
                .map_err(|_| anyhow::anyhow!("credential lock"))?;
            let index = CredentialIdentity::current("chro-automation-index", service)?;
            let names = optional(store.as_ref(), &index)?
                .map(|text| serde_json::from_str(&text))
                .transpose()?
                .unwrap_or_default();
            action(store.as_ref(), &index, names)
        })
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())
    }

    async fn change(
        store: Store,
        service: &'static str,
        name: String,
        value: Option<String>,
    ) -> Result<StatusCode, ApiError> {
        validate_id(&name)?;
        indexed(store, service, move |store, index, mut names| {
            let id = CredentialIdentity::current(service, &name)?;
            // Order writes so a partial failure can leave only a missing entry,
            // never a newly saved secret that the index cannot discover.
            if let Some(value) = &value {
                if names.insert(name.clone()) {
                    store.save(index, &serde_json::to_string(&names)?)?;
                }
                store.save(&id, value)?;
            } else {
                store.delete(&id)?;
            }
            if service == SLACK_TOKENS {
                local_runtime::automations::slack_credentials_changed(
                    name.clone(),
                    value.is_some(),
                );
            }
            if value.is_none() && names.remove(&name) {
                store.save(index, &serde_json::to_string(&names)?)?;
            }
            Ok(StatusCode::NO_CONTENT)
        })
        .await
    }

    type Describe<T> = fn(String, String, Option<DateTime<Utc>>) -> anyhow::Result<T>;

    async fn states<T: Send + 'static>(
        state: AppState,
        store: Store,
        service: &'static str,
        describe: Describe<T>,
    ) -> Result<Json<Vec<T>>, ApiError> {
        let (kind, path) = if service == SLACK_TOKENS {
            ("slack_mention", "$.trigger.workspace")
        } else {
            ("webhook", "$.trigger.key_id")
        };
        // Include pre-index accounts referenced by existing triggers. Attribute
        // history to the trigger captured at delivery, even after later edits.
        let pool = state.runtime().db().pool();
        let configured: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT json_extract(intake, ?) FROM automations
             WHERE json_extract(intake,'$.trigger.kind') = ?",
        )
        .bind(path)
        .bind(kind)
        .fetch_all(pool)
        .await?;
        let rows: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT json_extract(external, ?), MAX(created_at) FROM automation_runs
             WHERE json_extract(external,'$.trigger.kind') = ? GROUP BY 1",
        )
        .bind(path)
        .bind(kind)
        .fetch_all(pool)
        .await?;
        let mut last: HashMap<_, _> = rows.into_iter().collect();
        let listed = indexed(store, service, move |store, _, mut names| {
            names.extend(configured);
            let mut result = Vec::new();
            for name in names {
                if validate_id(&name).is_err() {
                    continue;
                }
                if let Some(value) = optional(store, &CredentialIdentity::current(service, &name)?)?
                {
                    let received = last.remove(&name);
                    result.push(describe(name, value, received)?);
                }
            }
            Ok(result)
        })
        .await;
        match listed {
            Ok(result) => Ok(Json(result)),
            // Headless Linux or an isolated temporary HOME may lack an OS
            // keychain; read-only listing renders as unconfigured, like
            // `/rpc/issue-accounts/:provider`, while PUT/DELETE still fail.
            Err(_) => Ok(Json(Vec::new())),
        }
    }

    async fn slack(
        State(state): State<AppState>,
        Extension(store): Extension<Store>,
    ) -> Result<Json<Vec<AutomationSlackConnection>>, ApiError> {
        states(
            state,
            store,
            SLACK_TOKENS,
            |workspace, stored, last_received_at| {
                let tokens = slack_tokens(&workspace, stored)?;
                Ok(AutomationSlackConnection {
                    workspace,
                    workspace_name: tokens.workspace_name,
                    has_bot_token: tokens.bot_token.is_some(),
                    last_received_at,
                })
            },
        )
        .await
    }

    async fn webhooks(
        State(state): State<AppState>,
        Extension(store): Extension<Store>,
    ) -> Result<Json<Vec<AutomationWebhookKey>>, ApiError> {
        states(
            state,
            store,
            WEBHOOK_KEYS,
            |key_id, secret, last_received_at| {
                let suffix = secret
                    .chars()
                    .skip(secret.chars().count().saturating_sub(4))
                    .collect::<String>();
                let masked_secret = if secret.chars().count() >= 8 {
                    format!("****{suffix}")
                } else {
                    "****".into()
                };
                Ok(AutomationWebhookKey {
                    key_id,
                    masked_secret,
                    last_received_at,
                })
            },
        )
        .await
    }

    pub(super) fn loopback_url(value: &str) -> Option<reqwest::Url> {
        if !value.starts_with("http://127.0.0.1:") && !value.starts_with("http://[::1]:") {
            return None;
        }
        let url = reqwest::Url::parse(value).ok()?;
        // A prefix alone also matches URLs with userinfo before an external host.
        matches!(url.host_str(), Some("127.0.0.1" | "[::1]")).then_some(url)
    }

    #[derive(Clone)]
    pub(super) struct AuthTestUrl(pub String);

    async fn resolve_workspace(
        input: &mut SaveAutomationSlackConnection,
        endpoint: Option<&str>,
    ) -> Result<(), ApiError> {
        if !token(&input.app_token, "xapp-") {
            return Err(invalid());
        }
        let Some(bot) = &input.bot_token else {
            return validate_id(&input.workspace);
        };
        if !token(bot, "xoxb-") {
            return Err(invalid());
        }
        let url = match endpoint {
            Some(value) => loopback_url(value).ok_or_else(invalid)?,
            None => std::env::var("CHRO_SLACK_AUTH_TEST_URL")
                .ok()
                .and_then(|value| loopback_url(&value))
                .unwrap_or_else(|| "https://slack.com/api/auth.test".parse().unwrap()),
        };
        let response = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| invalid())?
            .post(url)
            .bearer_auth(bot)
            .send()
            .await
            .map_err(|_| invalid())?;
        if !response.status().is_success() {
            return Err(invalid());
        }
        let data: Value = response.json().await.map_err(|_| invalid())?;
        let id = data["team_id"].as_str().ok_or_else(invalid)?;
        validate_id(id)?;
        if data["ok"] != true || (!input.workspace.is_empty() && input.workspace != id) {
            return Err(invalid());
        }
        input.workspace = id.to_owned();
        input.workspace_name = data["team"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        Ok(())
    }

    async fn save_slack(
        State(state): State<AppState>,
        Extension(store): Extension<Store>,
        endpoint: Option<Extension<AuthTestUrl>>,
        body: Result<Json<SaveAutomationSlackConnection>, JsonRejection>,
    ) -> Result<Json<AutomationSlackConnection>, ApiError> {
        let Json(mut input) = body.map_err(|_| invalid())?;
        resolve_workspace(
            &mut input,
            endpoint.as_ref().map(|Extension(url)| url.0.as_str()),
        )
        .await?;
        let last_received_at = sqlx::query_scalar(
            "SELECT MAX(created_at) FROM automation_runs
             WHERE json_extract(external,'$.trigger.kind') = 'slack_mention'
             AND json_extract(external,'$.trigger.workspace') = ?",
        )
        .bind(&input.workspace)
        .fetch_one(state.runtime().db().pool())
        .await?;
        let value = serde_json::to_string(&input).map_err(|_| invalid())?;
        change(store, SLACK_TOKENS, input.workspace.clone(), Some(value)).await?;
        Ok(Json(AutomationSlackConnection {
            workspace: input.workspace,
            workspace_name: input.workspace_name,
            has_bot_token: input.bot_token.is_some(),
            last_received_at,
        }))
    }

    async fn save_webhook(
        Extension(store): Extension<Store>,
        body: Result<Json<SaveAutomationWebhookKey>, JsonRejection>,
    ) -> Result<StatusCode, ApiError> {
        let Json(input) = body.map_err(|_| invalid())?;
        if !(8..=4096).contains(&input.secret.len())
            || input
                .secret
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || input.key_id.contains(&input.secret)
        {
            return Err(invalid());
        }
        change(store, WEBHOOK_KEYS, input.key_id, Some(input.secret)).await
    }

    async fn delete_slack(
        Extension(store): Extension<Store>,
        Path(name): Path<String>,
    ) -> Result<StatusCode, ApiError> {
        change(store, SLACK_TOKENS, name, None).await
    }

    async fn delete_webhook(
        Extension(store): Extension<Store>,
        Path(name): Path<String>,
    ) -> Result<StatusCode, ApiError> {
        change(store, WEBHOOK_KEYS, name, None).await
    }
}

// RFC 2104, SHA-256 block size 64. Compare the complete binary MAC, never
// a prefix or a decoded string. The body has not passed through a JSON parser.
fn valid_signature(key: &[u8], body: &[u8], header: &str) -> bool {
    let Some(hex) = header.strip_prefix("sha256=") else {
        return false;
    };
    if key.is_empty() || hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let mut supplied = [0u8; 32];
    for (index, byte) in supplied.iter_mut().enumerate() {
        let Ok(parsed) = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16) else {
            return false;
        };
        *byte = parsed;
    }
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new()
        .chain_update(block.map(|b| b ^ 0x36))
        .chain_update(body)
        .finalize();
    let expected = Sha256::new()
        .chain_update(block.map(|b| b ^ 0x5c))
        .chain_update(inner)
        .finalize();
    bool::from(expected[..].ct_eq(&supplied))
}

fn signed_plugin_body(
    hook: &server_contract::plugins::Webhook,
    key: &[u8],
    body: &[u8],
    headers: &HeaderMap,
) -> Result<Value, StatusCode> {
    let signature = &hook.signature;
    let mut values = headers.get_all(signature.header.as_str()).iter();
    let mac = values
        .next()
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix(&signature.prefix))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if values.next().is_some() || !valid_signature(key, body, &format!("sha256={mac}")) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST)
}

async fn plugin_webhook(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<IntakeRun>, StatusCode> {
    use local_runtime::plugins;
    let service = AutomationService::new(state.runtime());
    let project = service
        .plugin_project(id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    let trigger = service
        .settings(id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?
        .trigger;
    let name = trigger.as_plugin().ok_or(StatusCode::NOT_FOUND)?.plugin;
    let view = plugins::list(state.pool(), project)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .plugins
        .into_iter()
        .find(|v| v.plugin == name && v.enabled && v.trusted)
        .ok_or(StatusCode::NOT_FOUND)?;
    let hook = view
        .manifest
        .and_then(|m| m.connector)
        .ok_or(StatusCode::NOT_FOUND)?
        .webhook;
    let identity = CredentialIdentity::plugin(project, &name, &hook.signature.secret)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let key = tokio::task::spawn_blocking(move || KeychainCredentials.load(&identity)).await;
    let ledger = db::plugins::Ledger::new(state.pool(), project);
    let Ok(Ok(key)) = key else {
        let _ = ledger
            .error(&name, &view.sha256, "keychain read failed")
            .await;
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let value = match signed_plugin_body(&hook, key.as_bytes(), &body, &headers) {
        Ok(v) => v,
        Err(code) => {
            let _ = ledger
                .error(&name, &view.sha256, "invalid webhook signature or JSON")
                .await;
            return Err(code);
        }
    };
    let digest = format!("{:x}", Sha256::digest(&body));
    finish_delivery(async move {
        let current = plugins::list(state.pool(), project).await?;
        if !current
            .plugins
            .iter()
            .any(|p| p.plugin == name && p.sha256 == view.sha256 && p.enabled)
        {
            return Err(local_runtime::RuntimeError::Invalid(
                "connector changed".into(),
            ));
        }
        AutomationService::new(state.runtime())
            .verified_plugin(id, &trigger, &hook, digest, value)
            .await
    })
    .await
    .map_err(|e| e.into_response().status())
}

async fn webhook(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    receive_signed(state, id, headers, body, |key| secret(WEBHOOK_KEYS, key))
        .await
        .into_response()
}

async fn receive_signed<F: std::future::Future<Output = anyhow::Result<String>>>(
    state: AppState,
    id: Uuid,
    headers: HeaderMap,
    body: Bytes,
    load: impl FnOnce(String) -> F,
) -> Result<Json<IntakeRun>, StatusCode> {
    let mut signatures = headers.get_all("x-hub-signature-256").iter();
    let Some(header) = signatures.next().and_then(|v| v.to_str().ok()) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    if signatures.next().is_some() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let service = AutomationService::new(state.runtime());
    let AutomationTrigger::Webhook { key_id, .. } = service
        .settings(id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?
        .trigger
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    let key = load(key_id.clone())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !valid_signature(key.as_bytes(), &body, header) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    // The header is not signed. Deduplicate on the signed bytes themselves.
    let digest = format!("{:x}", Sha256::digest(&body));
    finish_delivery(async move {
        AutomationService::new(state.runtime())
            .verified_webhook(id, &key_id, digest, value)
            .await
    })
    .await
    .map_err(|error| error.into_response().status())
}

const SOCKET_OPEN: &str = "https://slack.com/api/apps.connections.open";

fn slack_connector(
    runtime: LocalRuntime,
    workspace: String,
) -> futures::future::BoxFuture<'static, ()> {
    #[cfg(test)]
    if workspace == connection_tests::ROTATION_WORKSPACE {
        connection_tests::CONNECTED.notify_one();
        return Box::pin(std::future::pending());
    }
    Box::pin(async move {
        let mut backoff = 5;
        loop {
            let result = async {
                let stored = match secret(SLACK_TOKENS, workspace.clone()).await {
                    // A newly started watcher may have missed a prior deletion.
                    // The next save interrupts this wait.
                    Err(err) if missing(&err) => return std::future::pending().await,
                    result => result?,
                };
                let token = slack_tokens(&workspace, stored)?.app_token;
                socket_session(&runtime, &workspace, &token, SOCKET_OPEN).await
            }
            .await;
            // Errors from the HTTP stack may contain the one-time socket URL.
            if result.is_err() {
                tracing::warn!("Slack Socket Mode disconnected; retrying");
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(120);
            } else {
                backoff = 5;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    })
}

// reqwest provides TLS and certificate validation for both requests. The
// workspace tungstenite build handles websocket framing, without a TLS backend.
async fn socket_session(
    runtime: &LocalRuntime,
    workspace: &str,
    token: &str,
    endpoint: &str,
) -> anyhow::Result<()> {
    use tokio_tungstenite::{
        tungstenite::{
            handshake::{client::generate_key, derive_accept_key},
            protocol::{Role, WebSocketConfig},
            Message,
        },
        WebSocketStream,
    };
    anyhow::ensure!(token.starts_with("xapp-"), "Slack app token required");
    let client = reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let response: Value = client
        .post(endpoint)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    anyhow::ensure!(response["ok"] == true, "Slack connection rejected");
    let mut url = reqwest::Url::parse(response["url"].as_str().unwrap_or_default())?;
    let scheme = match url.scheme() {
        "wss" if url.host_str().is_some_and(|s| s.ends_with(".slack.com")) => "https",
        "ws" if cfg!(test) && url.host_str() == Some("127.0.0.1") => "http",
        _ => anyhow::bail!("invalid Slack socket destination"),
    };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("socket scheme"))?;
    let key = generate_key();
    let upgrade = client
        .get(url)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .send()
        .await?;
    anyhow::ensure!(
        upgrade.status() == StatusCode::SWITCHING_PROTOCOLS
            && upgrade
                .headers()
                .get("sec-websocket-accept")
                .and_then(|v| v.to_str().ok())
                == Some(derive_accept_key(key.as_bytes()).as_str()),
        "invalid websocket handshake"
    );
    let config = WebSocketConfig {
        max_message_size: Some(512 * 1024),
        max_frame_size: Some(512 * 1024),
        ..Default::default()
    };
    let mut ws =
        WebSocketStream::from_raw_socket(upgrade.upgrade().await?, Role::Client, Some(config))
            .await;
    // A slow worktree must not block acknowledgements or pongs. Keep event
    // order within this workspace and bound the number of buffered envelopes.
    let (send, mut recv) = tokio::sync::mpsc::channel::<Value>(32);
    let worker_runtime = runtime.clone();
    let team = workspace.to_owned();
    let worker = tokio::spawn(async move {
        while let Some(payload) = recv.recv().await {
            if AutomationService::new(&worker_runtime)
                .slack_event(&team, &payload)
                .await
                .is_err()
            {
                tracing::warn!("Slack automation delivery failed");
            }
        }
    });
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(120), ws.next()).await? {
        match frame? {
            Message::Text(text) => {
                let envelope: Value = serde_json::from_str(&text)?;
                if envelope["type"] == "disconnect" {
                    break;
                }
                let Some(id) = envelope["envelope_id"].as_str() else {
                    continue;
                };
                if envelope["type"] == "events_api" {
                    send.try_send(envelope["payload"].clone())
                        .map_err(|_| anyhow::anyhow!("Slack queue full"))?;
                }
                ws.send(Message::Text(json!({"envelope_id":id}).to_string()))
                    .await?;
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Close(_) => break,
            _ => {}
        }
    }
    drop(send);
    worker.await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use db::models::{AutomationNotify, AutomationOutcome, AutomationRun, AutomationTrigger};
    use local_runtime::automations::{
        AutomationDetail, AutomationList, AutomationView, CreateAutomation, Schedule,
        UpdateAutomation,
    };
    use server_contract::{BaseCodingAgent, ExecutorProfileId};

    use super::*;

    fn run(automation_id: Uuid, outcome: AutomationOutcome) -> AutomationRun {
        let mut run = AutomationRun::new(
            automation_id,
            Utc.with_ymd_and_hms(2026, 11, 30, 0, 0, 0).unwrap(),
            AutomationTrigger::Manual,
            outcome,
        );
        run.session_id = Some(Uuid::new_v4());
        run.detail = Some("exit 1".into());
        run
    }

    fn view(schedule: Schedule) -> AutomationView {
        let id = Uuid::new_v4();
        AutomationView {
            settings: Default::default(),
            id,
            project_id: Uuid::new_v4(),
            project_name: "chro".into(),
            name: "Morning check".into(),
            prompt: "Check CI".into(),
            schedule,
            timezone: "Asia/Tokyo".into(),
            executor_profile: Some(ExecutorProfileId::new(BaseCodingAgent::Codex)),
            use_worktree: true,
            reuse_session: false,
            session_id: None,
            precheck_command: Some("test -f flag".into()),
            precheck_timeout_secs: 60,
            notify: AutomationNotify::Failed,
            missed_run_grace_minutes: 720,
            enabled: true,
            completed: false,
            next_run_at: Some(Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_run: Some(run(id, AutomationOutcome::SkippedPrecheck)),
            unread: true,
            session_ids: vec![Uuid::new_v4()],
        }
    }

    /// The desktop app reads these routes with the shared contract types.
    #[test]
    fn the_app_contract_reads_every_view_the_routes_write() {
        let schedules = [
            Schedule::Interval { minutes: 30 },
            Schedule::Daily {
                time: "09:00".into(),
            },
            Schedule::Weekdays {
                time: "09:00".into(),
            },
            Schedule::Weekly {
                weekday: 1,
                time: "09:00".into(),
            },
            Schedule::Once {
                at: Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
            },
            Schedule::Custom {
                rrule: "FREQ=WEEKLY;BYDAY=MO".into(),
            },
        ];
        let views: Vec<_> = schedules.into_iter().map(view).collect();
        let list = AutomationList {
            quiet_session_ids: vec![Uuid::new_v4()],
            session_runs: vec![run(views[0].id, AutomationOutcome::NoReport)],
            automations: views.clone(),
        };
        let wire = serde_json::to_value(&list).unwrap();
        let read: server_contract::AutomationList = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(read.automations.len(), 6);
        assert_eq!(
            serde_json::to_value(&read.automations[3].schedule).unwrap(),
            wire["automations"][3]["schedule"]
        );
        assert_eq!(
            read.automations[0].notify,
            server_contract::AutomationNotify::Failed
        );
        assert_eq!(
            read.automations[0].last_run.as_ref().unwrap().outcome,
            server_contract::AutomationOutcome::SkippedPrecheck
        );
        assert_eq!(
            read.session_runs[0].outcome,
            server_contract::AutomationOutcome::NoReport
        );
        assert_eq!(read.automations[0].id.into_uuid(), views[0].id);

        let detail = AutomationDetail {
            automation: views[0].clone(),
            runs: vec![run(views[0].id, AutomationOutcome::Reported)],
        };
        let read: server_contract::AutomationDetail =
            serde_json::from_value(serde_json::to_value(&detail).unwrap()).unwrap();
        assert_eq!(
            read.runs[0].trigger,
            server_contract::AutomationTrigger::Manual
        );
    }

    /// What the app sends is what the routes accept.
    #[test]
    fn the_routes_accept_the_app_requests() {
        let create = server_contract::CreateAutomationRequest {
            missed_run_grace_minutes: None,
            project_id: server_contract::ProjectId::from_uuid(Uuid::new_v4()),
            prompt: "Check CI".into(),
            schedule: server_contract::AutomationSchedule::Weekly {
                weekday: 5,
                time: "18:30".into(),
            },
            timezone: "Asia/Tokyo".into(),
            name: None,
            executor_profile: None,
            use_worktree: Some(false),
            reuse_session: Some(true),
            session_id: Some(server_contract::TaskId::from_uuid(Uuid::new_v4())),
            precheck_command: None,
            precheck_timeout_secs: None,
            notify: Some(server_contract::AutomationNotify::Always),
            enabled: None,
        };
        let read: CreateAutomation =
            serde_json::from_value(serde_json::to_value(&create).unwrap()).unwrap();
        assert_eq!(
            read.schedule,
            Schedule::Weekly {
                weekday: 5,
                time: "18:30".into()
            }
        );
        assert_eq!(read.notify, Some(AutomationNotify::Always));

        let patch = server_contract::UpdateAutomationRequest {
            executor_profile: Some(None),
            precheck_command: Some(None),
            enabled: Some(false),
            ..Default::default()
        };
        let read: UpdateAutomation =
            serde_json::from_value(serde_json::to_value(&patch).unwrap()).unwrap();
        assert_eq!(read.executor_profile, Some(None));
        assert_eq!(read.precheck_command, Some(None));
        assert_eq!(read.enabled, Some(false));
        assert!(read.prompt.is_none());
    }
    #[test]
    fn hmac_checks_raw_bytes_and_long_keys() {
        let mac = "sha256=759c3a691a882fbfc4070344b2b4adc02e7eb14c0b5c937c00982e91e4a37d0f";
        assert!(valid_signature(&[b'a'; 131], b"Hello", mac));
        assert!(!valid_signature(&[b'a'; 131], b"Hello\n", mac));
        assert!(!valid_signature(&[b'a'; 131], b"Hello", &mac[7..]));
        assert!(!valid_signature(&[b'a'; 131], b"Hello", "sha256=00"));
        assert!(!valid_signature(b"", b"Hello", mac));
    }

    #[cfg(unix)]
    mod intake {
        use super::*;
        use crate::test_support;
        use db::models::{TaskRecord, TaskRun};
        use server_contract::IntakeStatus;
        use tokio::net::TcpListener;

        struct MockAgent(Option<std::ffi::OsString>);
        impl MockAgent {
            fn install() -> Self {
                let old = std::env::var_os("CLAUDE_BIN");
                std::env::set_var("CLAUDE_BIN", "/usr/bin/true");
                Self(old)
            }
        }

        impl Drop for MockAgent {
            fn drop(&mut self) {
                if let Some(old) = &self.0 {
                    std::env::set_var("CLAUDE_BIN", old);
                } else {
                    std::env::remove_var("CLAUDE_BIN");
                }
            }
        }

        async fn configured(app: &test_support::TestApp, trigger: Value, prompt: &str) -> Uuid {
            let project = app.project("intake").await;
            let input = serde_json::from_value(json!({
                "project_id":project.id, "prompt":prompt,"trigger":trigger,
                "executor_profile":{"executor":"CLAUDE_CODE"},
                "safety":{"allowed_senders":["U1","S"],"hourly_limit":1},"notify":"never"
            }))
            .unwrap();
            let created = create(State(app.state.clone()), Json(input))
                .await
                .unwrap()
                .0;
            assert!(created.automation.next_run_at.is_none());
            assert!(created.automation.use_worktree);
            assert_eq!(created.settings.safety.hourly_limit, 1);
            let id = created.automation.id.into_uuid();
            let service = AutomationService::new(app.state.runtime());
            assert!(service.run_now(id).await.is_err());
            service
                .tick(Utc::now() + chrono::Duration::days(2))
                .await
                .unwrap();
            assert!(service.detail(id).await.unwrap().runs.is_empty());
            id
        }

        #[tokio::test]
        async fn plugin_signature_filters_and_expands_only_declared_variables_once() {
            use server_contract::plugins::Webhook;
            let app = test_support::app().await;
            let trigger = server_contract::AutomationTrigger::plugin(
                "repo.alert".into(),
                Some("open".into()),
            );
            let id = configured(&app, json!(trigger), "{{ticket.title}} {{payload}}").await;
            let hook:Webhook=serde_json::from_value(json!({"signature":{"scheme":"hmac-sha256","header":"X-Sig","secret":"key","prefix":"v1="},"event":"/event","accept":["open"],"vars":{"ticket.title":"/title"}})).unwrap();
            let mut headers = HeaderMap::new();
            let mac = "v1=8cbc9536ee6baf6b6612104a147d3506c4db4a381ae3ad71f7607226fe80f958";
            headers.insert("x-sig", mac.parse().unwrap());
            let body = br#"{"event":"open","title":"<x>{{author}}"}"#;
            assert!(signed_plugin_body(&hook, b"wrong", body, &headers).is_err());
            let value = signed_plugin_body(&hook, b"test key", body, &headers).unwrap();
            headers.append("X-Sig", mac.parse().unwrap());
            assert!(signed_plugin_body(&hook, b"test key", body, &headers).is_err());
            let service = AutomationService::new(app.state.runtime());
            assert!(service
                .verified_plugin(id, &trigger, &hook, "bad".into(), json!({"event":"closed"}))
                .await
                .is_err());
            let run = service
                .verified_plugin(id, &trigger, &hook, "digest".into(), value)
                .await
                .unwrap();
            let prompt: String =
                sqlx::query_scalar("SELECT pending_prompt FROM automation_runs WHERE id=?")
                    .bind(run.id)
                    .fetch_one(app.pool())
                    .await
                    .unwrap();
            assert!(prompt.contains("&lt;x&gt;{{author}}"));
            assert!(!prompt.contains("\"event\""));
        }

        #[tokio::test]
        async fn webhook_rejects_tampering_then_launches_once_with_extracted_payload() {
            let _lock = test_support::agent_config_lock().await;
            let _agent = MockAgent::install();
            let app = test_support::app().await;
            let id = configured(
                &app,
                json!({"kind":"webhook","key_id":"sentry","payload_pointer":"/event"}),
                "Investigate {{payload.title}}",
            )
            .await;
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-hub-signature-256",
                "sha256=609a0fb41347d880ac64d4a239b54070d228c1e6811fcbf0c42f1f57d0952c2a"
                    .parse()
                    .unwrap(),
            );
            let send = |body| {
                receive_signed(
                    app.state.clone(),
                    id,
                    headers.clone(),
                    Bytes::from_static(body),
                    |key| async move {
                        assert_eq!(key, "sentry");
                        Ok("mock signing key".to_owned())
                    },
                )
            };
            assert_eq!(send(b"{}").await.unwrap_err(), StatusCode::UNAUTHORIZED);
            assert!(TaskRun::list_all(app.pool()).await.unwrap().is_empty());
            let body = br#"{"author":"S","event":{"title":"Crash"}}"#;
            let (first, second) = tokio::join!(send(body), send(body));
            let result = first.unwrap().0;
            let other = second.unwrap().0;
            assert_eq!(result.run.id, other.run.id);
            let received = connection_tests::legacy_receipt(
                &app,
                WEBHOOK_KEYS,
                "sentry",
                "mock signing key",
                server_contract::AUTOMATION_WEBHOOK_KEYS,
            )
            .await;
            assert_eq!(received, result.run.created_at.unwrap());
            let turns = TaskRun::list_all(app.pool()).await.unwrap();
            assert_eq!(turns.len(), 1, "{result:?}");
            let sessions = db::models::TaskSession::list_all(app.pool()).await.unwrap();
            let prompt = sessions[0].prompt.as_deref().unwrap();
            assert!(prompt.contains("Crash") && prompt.contains("human approval"));
        }

        #[tokio::test]
        async fn write_gate_requires_a_human_for_each_proposal() {
            use approvals::{ApprovalActor, ApprovalResponse, ApprovalStatus};
            let app = test_support::app().await;
            let id = configured(
                &app,
                json!({"kind":"linear_assigned","team":"ENG","assignee":"bot"}),
                "{{issue_key}}",
            )
            .await;
            let runtime = app.state.runtime();
            let service = AutomationService::new(runtime);
            let event = |team| {
                serde_json::from_value(json!({
                    "kind":"linear_assigned","team":team,"assignee":"bot","event_id":"issue-1",
                    "author":"unlisted","issue":{"identifier":"ENG-1"}
                }))
                .unwrap()
            };
            assert!(service.issue_event(id, event("OTHER")).await.is_err());
            let held = service.issue_event(id, event("ENG")).await.unwrap();
            assert_eq!(held.external.unwrap().status, IntakeStatus::AccessPending);

            // Attach a live fixture turn without launching a process. A
            // pending operation must be visible on the normal approvals feed.
            let project = service.detail(id).await.unwrap().automation.project_id;
            let task = TaskRecord::new(project, "approval fixture", None);
            task.insert(app.pool()).await.unwrap();
            let mut turn = TaskRun::new_local(task.id, None);
            turn.status = db::types::RunStatus::Running;
            turn.insert(app.pool()).await.unwrap();
            sqlx::query(
                "UPDATE automation_runs SET task_run_id=?,session_id=?,outcome='running',
                external=json_set(external,'$.status','admitted'), pending_prompt=NULL WHERE id=?",
            )
            .bind(turn.id)
            .bind(task.id)
            .bind(held.id)
            .execute(app.pool())
            .await
            .unwrap();
            for (actor, allowed) in [
                (
                    ApprovalActor::Agent {
                        session: Uuid::new_v4(),
                    },
                    false,
                ),
                (ApprovalActor::User, true),
            ] {
                let mut feed = runtime.approvals().subscribe();
                let proposal = server_contract::AutomationWriteRequest {
                    action: "git push".into(),
                    destination: "origin/topic".into(),
                    contents: "commit abc".into(),
                };
                let request =
                    write_approval(State(app.state.clone()), Path(turn.id), Json(proposal));
                let respond = async {
                    let pending = tokio::time::timeout(Duration::from_secs(5), feed.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(pending.status, ApprovalStatus::Pending);
                    assert_eq!(
                        pending.request.tool_input["proposal"]["destination"],
                        "origin/topic"
                    );
                    runtime
                        .approvals()
                        .respond(
                            &pending.request.id,
                            ApprovalResponse {
                                status: ApprovalStatus::Approved,
                                answers: None,
                                responded_by: actor,
                            },
                        )
                        .await
                        .unwrap();
                };
                let (decision, ()) = tokio::join!(request, respond);
                assert_eq!(decision.unwrap().0.approved, allowed);
            }
        }

        #[tokio::test]
        async fn external_edits_never_enable_the_clock_and_denial_is_final() {
            let app = test_support::app().await;
            let id=configured(&app,json!({"kind":"github_event","repository":"test/repo","event":{"kind":"label_added","label":"ready"}}),"Review {{pr.number}}").await;
            let service = AutomationService::new(app.state.runtime());
            let event = |label| {
                serde_json::from_value(json!({"kind":"github_event","event_id":"event","author":"unlisted",
                "repository":"test/repo","event":{"kind":"label_added","label":label},"pr":{"number":42}})).unwrap()
            };
            assert!(service.issue_event(id, event("other")).await.is_err());
            let held = service.issue_event(id, event("ready")).await.unwrap();
            let denied = service.decide_access(id, held.id, false).await.unwrap();
            assert_eq!(denied.external.unwrap().status, IntakeStatus::Denied);
            assert!(service.decide_access(id, held.id, true).await.is_err());
            for enabled in [false, true] {
                let patch = serde_json::from_value(json!({"enabled":enabled})).unwrap();
                let after = update(State(app.state.clone()), Path(id), Json(patch))
                    .await
                    .unwrap()
                    .0;
                assert_eq!(after.settings.trigger.as_str(), "github_event");
                assert_eq!(after.automation.enabled, enabled);
                assert!(after.automation.next_run_at.is_none());
            }
            assert!(TaskRun::list_all(app.pool()).await.unwrap().is_empty());
        }

        #[tokio::test]
        async fn socket_mode_acks_starts_holds_and_rate_limits() {
            use tokio_tungstenite::tungstenite::Message;
            let _lock = test_support::agent_config_lock().await;
            let _agent = MockAgent::install();
            let app = test_support::app().await;
            let id=configured(&app,json!({"kind":"slack_mention","workspace":"T1","channel":"C1","mention":"<@BOT>","continue_thread":true}),"Review {{message}} by {{author}}").await;
            let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!(
                "http://{}/api/apps.connections.open",
                http.local_addr().unwrap()
            );
            let addr = socket.local_addr().unwrap();
            let mock = Router::new().route(
                "/api/apps.connections.open",
                post(move |headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer xapp-test");
                    Json(json!({"ok":true,"url":format!("ws://{addr}/link")}))
                }),
            );
            let server = tokio::spawn(async move { axum::serve(http, mock).await.unwrap() });
            let sender = tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(socket.accept().await.unwrap().0)
                    .await
                    .unwrap();
                for (index, user) in ["U1", "stranger", "U1"].iter().enumerate() {
                    let payload = json!({"team_id":"T1","event_id":format!("e{index}"),
                        "event":{"type":"app_mention","ts":format!("100.{index}"),"channel":"C1","text":"<@BOT> check","user":user}});
                    let envelope = json!({"envelope_id":index.to_string(),"type":"events_api","payload":payload});
                    ws.send(Message::Text(envelope.to_string())).await.unwrap();
                    let ack = ws.next().await.unwrap().unwrap().into_text().unwrap();
                    assert_eq!(
                        serde_json::from_str::<Value>(&ack).unwrap()["envelope_id"],
                        index.to_string()
                    );
                }
                ws.close(None).await.unwrap();
            });
            tokio::time::timeout(
                Duration::from_secs(30),
                socket_session(app.state.runtime(), "T1", "xapp-test", &endpoint),
            )
            .await
            .unwrap()
            .unwrap();
            sender.await.unwrap();
            server.abort();
            let detail = detail(State(app.state.clone()), Path(id)).await.unwrap().0;
            assert!(detail.automation.automation.unread);
            assert_eq!(detail.runs.len(), 3);
            let received = connection_tests::legacy_receipt(
                &app,
                SLACK_TOKENS,
                "T1",
                "xapp-test",
                server_contract::AUTOMATION_SLACK_CONNECTIONS,
            )
            .await;
            assert_eq!(received, detail.runs[0].run.created_at.unwrap());
            let [limited, held, started] = detail.runs.as_slice() else {
                unreachable!()
            };
            assert_eq!(
                limited.external.as_ref().unwrap().status,
                IntakeStatus::RateLimited
            );
            assert!(limited.run.session_id.is_none());
            assert_eq!(
                held.external.as_ref().unwrap().status,
                IntakeStatus::AccessPending
            );
            assert!(held.run.session_id.is_none());
            assert_eq!(
                started.external.as_ref().unwrap().status,
                IntakeStatus::Admitted
            );
            assert_eq!(started.run.trigger.as_str(), "slack_mention");
            let session = started
                .run
                .session_id
                .unwrap_or_else(|| panic!("{started:?}"))
                .into_uuid();
            let task = TaskRecord::get(app.pool(), session).await.unwrap();
            assert!(task.worktree_path.is_some(), "{task:?}");
            assert_eq!(TaskRun::list_all(app.pool()).await.unwrap().len(), 1);
            let service = AutomationService::new(app.state.runtime());
            let pending = held.run.id.into_uuid();
            let after = service.decide_access(id, pending, true).await.unwrap();
            assert_eq!(after.external.unwrap().status, IntakeStatus::RateLimited);
            assert!(service.decide_access(id, pending, true).await.is_err());
            assert_eq!(TaskRun::list_all(app.pool()).await.unwrap().len(), 1);
        }
    }
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use std::sync::Arc;
    use tower::ServiceExt;

    #[derive(Default)]
    struct Store(crate::test_support::MemoryCredentials);

    impl CredentialStore for Store {
        fn load(&self, id: &CredentialIdentity) -> anyhow::Result<String> {
            self.0.load(id).map_err(|_| keyring::Error::NoEntry.into())
        }
        fn save(&self, id: &CredentialIdentity, value: &str) -> anyhow::Result<()> {
            self.0.save(id, value)
        }
        fn delete(&self, id: &CredentialIdentity) -> anyhow::Result<()> {
            self.0.delete(id)
        }
    }

    async fn call(
        router: &Router,
        method: &str,
        uri: &str,
        payload: Value,
        expected: StatusCode,
    ) -> Value {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap();
        let res = router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), expected);
        let data = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        for secret in ["private", "xapp-", "xoxb-"] {
            assert!(!std::str::from_utf8(&data).unwrap().contains(secret));
        }
        if expected == StatusCode::OK {
            serde_json::from_slice(&data).unwrap()
        } else {
            Value::Null
        }
    }

    #[cfg(unix)]
    pub(super) async fn legacy_receipt(
        app: &crate::test_support::TestApp,
        service: &str,
        account: &str,
        value: &str,
        path: &str,
    ) -> chrono::DateTime<chrono::Utc> {
        let store = Arc::new(Store::default());
        store
            .save(
                &CredentialIdentity::current(service, account).unwrap(),
                value,
            )
            .unwrap();
        let router = connections::router(store).with_state(app.state.clone());
        let result = call(&router, "GET", path, Value::Null, StatusCode::OK).await;
        assert!(!result.to_string().contains(value));
        serde_json::from_value(result[0]["last_received_at"].clone()).unwrap()
    }

    #[tokio::test]
    async fn connector_credentials_round_trip_without_disclosing_secrets() {
        let app = crate::test_support::app().await;
        let store = Arc::new(Store::default());
        let router = connections::router(store.clone()).with_state(app.state.clone());
        let slack = server_contract::AUTOMATION_SLACK_CONNECTIONS;
        let hook = server_contract::AUTOMATION_WEBHOOK_KEYS;
        let tokens =
            json!({"workspace":"T1","app_token":"xapp-private","bot_token":"xoxb-private"});
        let key = json!({"key_id":"alerts","secret":"private-1234"});
        for debug in [
            format!(
                "{:?}",
                serde_json::from_value::<server_contract::SaveAutomationSlackConnection>(
                    tokens.clone()
                )
                .unwrap()
            ),
            format!(
                "{:?}",
                serde_json::from_value::<server_contract::SaveAutomationWebhookKey>(key.clone())
                    .unwrap()
            ),
        ] {
            assert!(debug.contains("[redacted]") && !debug.contains("private"));
        }
        for (path, service, name, input, bad, expected) in [
            (
                slack,
                SLACK_TOKENS,
                "T1",
                json!({"workspace":"T1","app_token":"xapp-private"}),
                json!({"workspace":"T1","app_token":"xapp-private","bot_token":"private"}),
                json!({"workspace":"T1","has_bot_token":false,"last_received_at":null}),
            ),
            (
                hook,
                WEBHOOK_KEYS,
                "alerts",
                key,
                json!({"key_id":"alerts","secret":"private"}),
                json!({"key_id":"alerts","masked_secret":"****1234","last_received_at":null}),
            ),
        ] {
            let id = CredentialIdentity::current(service, name).unwrap();
            if path == slack {
                assert_eq!(
                    call(&router, "PUT", path, input, StatusCode::OK).await,
                    expected
                );
            } else {
                call(&router, "PUT", path, input, StatusCode::NO_CONTENT).await;
            }
            let saved = store.load(&id).unwrap();
            if path == slack {
                assert_eq!(
                    slack_tokens(name, saved.clone()).unwrap().app_token,
                    "xapp-private"
                );
            } else {
                assert_eq!(saved, "private-1234");
            }
            call(&router, "PUT", path, bad, StatusCode::BAD_REQUEST).await;
            call(
                &router,
                "PUT",
                path,
                json!("private"),
                StatusCode::BAD_REQUEST,
            )
            .await;
            assert_eq!(store.load(&id).unwrap(), saved);
            assert_eq!(
                call(&router, "GET", path, Value::Null, StatusCode::OK).await,
                json!([expected])
            );
            call(
                &router,
                "DELETE",
                &format!("{path}/{name}"),
                Value::Null,
                StatusCode::NO_CONTENT,
            )
            .await;
            assert!(store.load(&id).is_err());
            assert_eq!(
                call(&router, "GET", path, Value::Null, StatusCode::OK).await,
                json!([])
            );
        }
    }

    #[test]
    fn auth_test_override_requires_a_loopback_host() {
        for url in ["http://127.0.0.1:1234/", "http://[::1]:1234/"] {
            assert!(connections::loopback_url(url).is_some());
        }
        for url in [
            "http://127.0.0.1:1234@example.org/",
            "http://[::1]:1234@example.org/",
            "http://localhost:1234/",
            "https://example.org/",
        ] {
            assert!(connections::loopback_url(url).is_none());
        }
    }

    pub(super) const ROTATION_WORKSPACE: &str = "TROTATE";
    pub(super) static CONNECTED: tokio::sync::Notify = tokio::sync::Notify::const_new();

    async fn automation(app: &crate::test_support::TestApp, trigger: Value) -> Uuid {
        let project = app.project(&Uuid::new_v4().to_string()).await;
        let input = serde_json::from_value(json!({
            "project_id":project.id, "prompt":"Review", "trigger":trigger,
            "executor_profile":{"executor":"CLAUDE_CODE"},
            "safety":{"allowed_senders":["U1"]}, "notify":"never"
        }))
        .unwrap();
        let Json(created) = create(State(app.state.clone()), Json(input)).await.unwrap();
        created.automation.id.into_uuid()
    }

    #[tokio::test]
    async fn slack_auth_resolves_and_rotates_only_verified_credentials() {
        let app = crate::test_support::app().await;
        let store = Arc::new(Store::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/auth.test", listener.local_addr().unwrap());
        let mock = Router::new().fallback(post(|headers: HeaderMap| async move {
            Json(match headers["authorization"].to_str().unwrap() {
                "Bearer xoxb-private" => {
                    json!({"ok":true,"team_id":ROTATION_WORKSPACE,"team":" Acme "})
                }
                "Bearer xoxb-rejected" => json!({"ok":false,"error":"xoxb-rejected"}),
                "Bearer xoxb-other" => json!({"ok":true,"team_id":"T2"}),
                _ => json!({"ok":true,"team_id":"."}),
            })
        }));
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let router = connections::router(store.clone())
            .layer(axum::Extension(connections::AuthTestUrl(url)))
            .with_state(app.state.clone());
        let path = server_contract::AUTOMATION_SLACK_CONNECTIONS;
        automation(
            &app,
            json!({"kind":"slack_mention","workspace":ROTATION_WORKSPACE,"channel":"C1"}),
        )
        .await;
        local_runtime::automations::install_slack_connector(slack_connector);
        app.state.runtime().start_automations();
        let connected = || tokio::time::timeout(Duration::from_secs(10), CONNECTED.notified());
        connected().await.unwrap();
        let tokens = json!({"app_token":"xapp-private","bot_token":"xoxb-private"});
        let expected = json!({
            "workspace":ROTATION_WORKSPACE,"workspace_name":"Acme",
            "has_bot_token":true,"last_received_at":null
        });
        assert_eq!(
            call(&router, "PUT", path, tokens, StatusCode::OK).await,
            expected
        );
        connected().await.unwrap();
        let id = CredentialIdentity::current(SLACK_TOKENS, ROTATION_WORKSPACE).unwrap();
        let saved = store.load(&id).unwrap();
        for body in [
            json!({"app_token":"xapp-new"}),
            json!({"workspace":ROTATION_WORKSPACE,"app_token":"xapp-new","bot_token":"xoxb-rejected"}),
            json!({"workspace":ROTATION_WORKSPACE,"app_token":"xapp-new","bot_token":"xoxb-other"}),
            json!({"app_token":"xapp-new","bot_token":"xoxb-invalid"}),
        ] {
            call(&router, "PUT", path, body, StatusCode::BAD_REQUEST).await;
            assert_eq!(store.load(&id).unwrap(), saved);
        }
        assert_eq!(
            call(&router, "GET", path, Value::Null, StatusCode::OK).await,
            json!([expected])
        );
        for file in ["chro.sqlite", "chro.sqlite-wal"] {
            let path = app.dir.path().join(file);
            if path.exists() {
                let bytes = std::fs::read(path).unwrap();
                assert!(!bytes.windows(5).any(|w| w == b"xapp-" || w == b"xoxb-"));
            }
        }
    }

    #[tokio::test]
    async fn deleting_automation_only_removes_last_dedicated_key() {
        let app = crate::test_support::app().await;
        let store = Arc::new(Store::default());
        let router = connections::router(store.clone()).with_state(app.state.clone());
        for key in ["hook-shared", "sentry"] {
            let id = CredentialIdentity::current(WEBHOOK_KEYS, key).unwrap();
            call(
                &router,
                "PUT",
                server_contract::AUTOMATION_WEBHOOK_KEYS,
                json!({"key_id":key,"secret":"private-1234"}),
                StatusCode::NO_CONTENT,
            )
            .await;
            let trigger = json!({"kind":"webhook","key_id":key});
            let first = automation(&app, trigger.clone()).await;
            let second = automation(&app, trigger).await;
            for target in [first, second] {
                call(
                    &router,
                    "DELETE",
                    &format!("/automations/{target}"),
                    Value::Null,
                    StatusCode::NO_CONTENT,
                )
                .await;
                assert_eq!(store.load(&id).is_ok(), target == first || key == "sentry");
            }
        }
    }

    #[tokio::test]
    async fn unavailable_keychain_lists_empty_on_get_and_rejects_writes() {
        struct NoKeychain;
        impl CredentialStore for NoKeychain {
            fn load(&self, _: &CredentialIdentity) -> anyhow::Result<String> {
                Err(keyring::Error::NoStorageAccess("no default keychain".into()).into())
            }
            fn save(&self, _: &CredentialIdentity, _: &str) -> anyhow::Result<()> {
                Err(keyring::Error::NoStorageAccess("no default keychain".into()).into())
            }
            fn delete(&self, _: &CredentialIdentity) -> anyhow::Result<()> {
                Err(keyring::Error::NoStorageAccess("no default keychain".into()).into())
            }
        }
        let app = crate::test_support::app().await;
        let router = connections::router(Arc::new(NoKeychain)).with_state(app.state.clone());
        assert_eq!(
            call(
                &router,
                "GET",
                server_contract::AUTOMATION_SLACK_CONNECTIONS,
                Value::Null,
                StatusCode::OK,
            )
            .await,
            json!([])
        );
        assert_eq!(
            call(
                &router,
                "GET",
                server_contract::AUTOMATION_WEBHOOK_KEYS,
                Value::Null,
                StatusCode::OK,
            )
            .await,
            json!([])
        );
        call(
            &router,
            "PUT",
            server_contract::AUTOMATION_WEBHOOK_KEYS,
            json!({"key_id":"alerts","secret":"secret-1234"}),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await;
    }
}
