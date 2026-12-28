//! The automation routes as configured automations: every view carries its
//! trigger and safety settings, every run where it came from; and the Slack
//! workspaces and webhook signing keys those triggers name. Sent through
//! the backend's host adapter with the shared contract types.

use std::time::Duration;

use anyhow::{anyhow, Context as _, Result};
use backend_api::backend::{HttpAdapter, READ_TIMEOUT};
use backend_protocol::{
    paths, AutomationAccessDecision, AutomationId, AutomationPatch, AutomationRunId,
    AutomationSlackConnection, AutomationWebhookKey, ConfiguredAutomation,
    ConfiguredAutomationDetail, ConfiguredAutomationList, CreateAutomationRequest, IntakeRun,
    SaveAutomationSlackConnection, SaveAutomationWebhookKey, AUTOMATION_SLACK_CONNECTIONS,
    AUTOMATION_WEBHOOK_KEYS,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use ui_core::host::{Method, Request};

use super::store::Connector;
use crate::services::backend::Backend;

/// A create or a change may wait on the server's scheduler, as the typed
/// client's write calls do.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) async fn list(backend: Backend) -> Result<ConfiguredAutomationList> {
    let request = get(paths::AUTOMATIONS.to_owned());
    decode(send(&backend, request, READ_TIMEOUT, "automations").await?)
}

pub(crate) async fn detail(
    backend: Backend,
    id: AutomationId,
) -> Result<ConfiguredAutomationDetail> {
    let request = get(paths::automation(id));
    decode(send(&backend, request, READ_TIMEOUT, "automation").await?)
}

pub(crate) async fn create(
    backend: Backend,
    request: ConfiguredAutomation<CreateAutomationRequest>,
) -> Result<()> {
    let request = json(Method::Post, paths::AUTOMATIONS.to_owned(), &request)?;
    send(&backend, request, WRITE_TIMEOUT, "create automation")
        .await
        .map(drop)
}

pub(crate) async fn update(
    backend: Backend,
    id: AutomationId,
    patch: AutomationPatch,
) -> Result<()> {
    let request = json(Method::Patch, paths::automation(id), &patch)?;
    send(&backend, request, WRITE_TIMEOUT, "update automation")
        .await
        .map(drop)
}

/// Admit or turn down an intake held for the owner's approval.
pub(crate) async fn decide_access(
    backend: Backend,
    id: AutomationId,
    run: AutomationRunId,
    approve: bool,
) -> Result<IntakeRun> {
    let request = json(
        Method::Post,
        access_path(id, run),
        &AutomationAccessDecision { approve },
    )?;
    decode(send(&backend, request, WRITE_TIMEOUT, "decide automation access").await?)
}

fn access_path(id: AutomationId, run: AutomationRunId) -> String {
    format!("/rpc/automations/{id}/access/{run}")
}

pub(crate) async fn slack_connections(backend: Backend) -> Result<Vec<AutomationSlackConnection>> {
    let request = get(rpc(AUTOMATION_SLACK_CONNECTIONS));
    decode(send(&backend, request, READ_TIMEOUT, "slack connections").await?)
}

/// Saving a workspace also reconnects its socket on the server. The server
/// reads the workspace and its name from the bot token (`auth.test`) and
/// answers with the workspace as it now lists it.
pub(crate) async fn save_slack_connection(
    backend: Backend,
    connection: SaveAutomationSlackConnection,
) -> Result<AutomationSlackConnection> {
    let request = json(Method::Put, rpc(AUTOMATION_SLACK_CONNECTIONS), &connection)?;
    decode(send(&backend, request, WRITE_TIMEOUT, "save slack connection").await?)
}

pub(crate) async fn webhook_keys(backend: Backend) -> Result<Vec<AutomationWebhookKey>> {
    let request = get(rpc(AUTOMATION_WEBHOOK_KEYS));
    decode(send(&backend, request, READ_TIMEOUT, "webhook keys").await?)
}

pub(crate) async fn save_webhook_key(
    backend: Backend,
    key: SaveAutomationWebhookKey,
) -> Result<()> {
    let request = json(Method::Put, rpc(AUTOMATION_WEBHOOK_KEYS), &key)?;
    send(&backend, request, WRITE_TIMEOUT, "save webhook key")
        .await
        .map(drop)
}

/// Forget a saved workspace: its socket stops.
pub(crate) async fn delete_connector(backend: Backend, connector: Connector) -> Result<()> {
    let request = Request {
        method: Method::Delete,
        path_and_query: connector_path(&connector),
        content_type: None,
        body: Vec::new(),
    };
    send(
        &backend,
        request,
        WRITE_TIMEOUT,
        "delete automation credential",
    )
    .await
    .map(drop)
}

/// The contract names the credential routes relative to `/rpc`.
fn rpc(route: &str) -> String {
    format!("/rpc{route}")
}

/// Ids are plain ASCII (letters, digits, `._-`) on both sides, so they are
/// a path segment as they are.
fn connector_path(connector: &Connector) -> String {
    match connector {
        Connector::SlackWorkspace(workspace) => {
            format!("{}/{workspace}", rpc(AUTOMATION_SLACK_CONNECTIONS))
        }
    }
}

fn get(path_and_query: String) -> Request {
    Request {
        method: Method::Get,
        path_and_query,
        content_type: None,
        body: Vec::new(),
    }
}

fn json(method: Method, path_and_query: String, body: &impl Serialize) -> Result<Request> {
    Ok(Request {
        method,
        path_and_query,
        content_type: Some("application/json".to_owned()),
        body: serde_json::to_vec(body).context("encode automation request")?,
    })
}

/// The answer's body, or the server's reason for refusing.
async fn send(
    backend: &Backend,
    request: Request,
    timeout: Duration,
    operation: &str,
) -> Result<Vec<u8>> {
    let response = backend
        .adapter()
        .request(request, timeout)
        .await
        .map_err(|error| anyhow!("{operation} request: {error}"))?;
    checked(response.status, response.body, operation)
}

fn checked(status: u16, body: Vec<u8>, operation: &str) -> Result<Vec<u8>> {
    if (200..300).contains(&status) {
        return Ok(body);
    }
    let detail = refusal_detail(&body);
    if detail.is_empty() {
        Err(anyhow!("{operation} failed: {status}"))
    } else {
        Err(anyhow!("{operation} failed: {status}: {detail}"))
    }
}

/// `{"error":{"message":…}}`, `{"message":…}`, `{"error":"…"}` or the text.
fn refusal_detail(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return text.trim().to_owned();
    };
    value
        .pointer("/error/message")
        .or_else(|| value.get("message"))
        .or_else(|| value.get("error"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| text.trim().to_owned())
}

fn decode<T: DeserializeOwned>(body: Vec<u8>) -> Result<T> {
    serde_json::from_slice(&body).context("decode automation response")
}

#[cfg(test)]
mod tests {
    use backend_protocol::{AutomationSafetyPolicy, AutomationSettings, AutomationTrigger};
    use serde_json::json;

    use super::*;

    #[test]
    fn a_configured_create_travels_with_its_trigger_and_limits() {
        let request = ConfiguredAutomation {
            automation: CreateAutomationRequest {
                missed_run_grace_minutes: None,
                project_id: backend_protocol::ProjectId::from_uuid(uuid::Uuid::nil()),
                prompt: "{{message}}".into(),
                schedule: backend_protocol::AutomationSchedule::Other(serde_json::Value::Null),
                timezone: String::new(),
                name: None,
                executor_profile: None,
                use_worktree: Some(true),
                reuse_session: Some(false),
                session_id: None,
                precheck_command: None,
                precheck_timeout_secs: None,
                notify: None,
                enabled: None,
            },
            settings: AutomationSettings {
                trigger: AutomationTrigger::Webhook {
                    key_id: "sentry".into(),
                    payload_pointer: "/event".into(),
                },
                safety: AutomationSafetyPolicy {
                    max_minutes: 20,
                    ..Default::default()
                },
            },
        };
        let sent = json(Method::Post, paths::AUTOMATIONS.to_owned(), &request).unwrap();
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path_and_query, "/rpc/automations");
        assert_eq!(sent.content_type.as_deref(), Some("application/json"));
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(
            body["trigger"],
            json!({"kind": "webhook", "key_id": "sentry", "payload_pointer": "/event"})
        );
        assert_eq!(body["safety"]["max_minutes"], 20);
        assert_eq!(body["safety"]["require_approval_for_external_writes"], true);
        assert_eq!(body["prompt"], "{{message}}");
    }

    #[test]
    fn an_access_decision_names_the_held_run() {
        let id = AutomationId::from_uuid(uuid::Uuid::from_u128(1));
        let run = AutomationRunId::from_uuid(uuid::Uuid::from_u128(2));
        let sent = json(
            Method::Post,
            access_path(id, run),
            &AutomationAccessDecision { approve: true },
        )
        .unwrap();
        assert_eq!(
            sent.path_and_query,
            format!("/rpc/automations/{id}/access/{run}")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&sent.body).unwrap(),
            json!({"approve": true})
        );
    }

    #[test]
    fn a_refusal_carries_the_servers_reason() {
        let error = checked(
            400,
            br#"{"error":{"message":"automation disabled or changed"}}"#.to_vec(),
            "decide automation access",
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "decide automation access failed: 400: automation disabled or changed"
        );
        assert_eq!(
            checked(502, Vec::new(), "automations")
                .unwrap_err()
                .to_string(),
            "automations failed: 502"
        );
        assert_eq!(checked(200, b"{}".to_vec(), "x").unwrap(), b"{}");
    }

    #[test]
    fn a_list_reads_external_runs_with_their_origin() {
        let body = json!({
            "automations": [],
            "quiet_session_ids": [],
            "session_runs": [{
                "id": "00000000-0000-0000-0000-000000000003",
                "automation_id": "00000000-0000-0000-0000-000000000001",
                "scheduled_for": "2026-12-28T01:31:00Z",
                "trigger": "manual",
                "outcome": "reported",
                "external": {
                    "trigger": {"kind": "slack_mention", "workspace": "T", "channel": "C",
                                "mention": "@chro", "continue_thread": true},
                    "author": "U1", "channel": "C", "thread_url": "",
                    "max_minutes": 30, "max_turns": 40,
                    "require_approval_for_external_writes": true,
                    "status": "access_pending"
                }
            }]
        });
        let list: ConfiguredAutomationList = decode(serde_json::to_vec(&body).unwrap()).unwrap();
        let run = &list.session_runs[0];
        assert_eq!(
            run.external.as_ref().unwrap().status,
            backend_protocol::IntakeStatus::AccessPending
        );
        assert_eq!(run.run.trigger.as_str(), "slack_mention");
    }

    #[test]
    fn credential_routes_live_under_rpc_and_name_the_id_to_forget() {
        assert_eq!(
            rpc(AUTOMATION_SLACK_CONNECTIONS),
            "/rpc/automation-slack-connections"
        );
        assert_eq!(rpc(AUTOMATION_WEBHOOK_KEYS), "/rpc/automation-webhook-keys");
        assert_eq!(
            connector_path(&Connector::SlackWorkspace("T0123ABCD".into())),
            "/rpc/automation-slack-connections/T0123ABCD"
        );
        let save = crate::automations::draft::SlackConnectionForm {
            app_token: "xapp-1".into(),
            bot_token: "xoxb-1".into(),
        }
        .request()
        .unwrap();
        let sent = json(Method::Put, rpc(AUTOMATION_SLACK_CONNECTIONS), &save).unwrap();
        assert_eq!(sent.method, Method::Put);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&sent.body).unwrap(),
            json!({"workspace": "", "app_token": "xapp-1", "bot_token": "xoxb-1"}),
            "the server resolves the workspace from the bot token"
        );
        let key = SaveAutomationWebhookKey {
            key_id: "hook-0123".into(),
            secret: "whsec_0123456789".into(),
        };
        let sent = json(Method::Put, rpc(AUTOMATION_WEBHOOK_KEYS), &key).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&sent.body).unwrap(),
            json!({"key_id": "hook-0123", "secret": "whsec_0123456789"})
        );
    }

    #[test]
    fn a_saved_workspace_answers_with_its_resolved_name() {
        let body = checked(
            200,
            br#"{"workspace":"T04DEMO001","workspace_name":"Acme","has_bot_token":true,"last_received_at":null}"#
                .to_vec(),
            "save slack connection",
        )
        .unwrap();
        let saved: AutomationSlackConnection = decode(body).unwrap();
        assert_eq!(saved.workspace, "T04DEMO001");
        assert_eq!(saved.workspace_name.as_deref(), Some("Acme"));
        assert!(saved.has_bot_token);
        let refused = checked(
            400,
            br#"{"error":{"message":"invalid automation credential or identifier"}}"#.to_vec(),
            "save slack connection",
        );
        assert!(refused.is_err());
    }

    #[test]
    fn credential_lists_read_without_secrets() {
        let slack: Vec<AutomationSlackConnection> = decode(
            br#"[{"workspace":"T1","has_bot_token":true,"last_received_at":null}]"#.to_vec(),
        )
        .unwrap();
        assert!(slack[0].has_bot_token);
        let keys: Vec<AutomationWebhookKey> = decode(
            br#"[{"key_id":"sentry","masked_secret":"****3f9a","last_received_at":"2026-12-28T01:00:00Z"}]"#
                .to_vec(),
        )
        .unwrap();
        assert_eq!(keys[0].masked_secret, "****3f9a");
        assert!(keys[0].last_received_at.is_some());
    }
}
