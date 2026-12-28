//! Remote hosts: the registry the desktop's Settings › 接続 edits, each
//! host's status, and the connection of a turn running on one.
use crate::{ApiError, AppState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use local_runtime::LocalRuntime;
use server_contract::{
    AddRemoteHostRequest, ExecutionLocation, RemoteHostDetails, RemoteHostId, RemoteHostProbe,
    RemoteHostProtocol, RemoteTurnConnection, SshHostCandidate, UpdateRemoteHostRequest,
};
use uuid::Uuid;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/remote-hosts", get(list).post(add))
        .route(
            "/remote-hosts/:id",
            axum::routing::patch(update).delete(remove),
        )
        .route("/remote-hosts/:id/check", post(check))
        .route("/remote-hosts/turns/:run_id", get(turn_connection))
        .route("/remote-hosts/turns/:run_id/reconnect", post(reconnect))
}

/// Remote hosts are a beta this profile opts into.
pub(crate) fn require_beta() -> Result<(), ApiError> {
    if settings::remote_hosts_beta_enabled() {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "Turn on Remote hosts in Settings › Beta features first".into(),
        ))
    }
}

fn bad_request(error: anyhow::Error) -> ApiError {
    ApiError::BadRequest(error.to_string())
}

/// A location a client sent for a new session or turn. A remote host needs
/// the beta; the session start checks that the host exists and is on.
pub(crate) fn requested_location(
    value: Option<&str>,
) -> Result<Option<ExecutionLocation>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let location = value
        .parse::<ExecutionLocation>()
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    if location.remote_host().is_some() {
        require_beta()?;
    }
    Ok(Some(location))
}

/// A location as a person names it: `computer`, `cloud`, or a remote host by
/// name or id (`host:<id>` also works).
pub(crate) fn named_location(
    runtime: &LocalRuntime,
    value: &str,
) -> Result<ExecutionLocation, String> {
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        "computer" => return Ok(ExecutionLocation::Computer),
        "cloud" => return Ok(ExecutionLocation::Cloud),
        _ => {}
    }
    let host = runtime
        .remote_hosts()
        .find(value)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            format!(
                "no remote host is named '{value}'; use computer, cloud, or a host's name or id"
            )
        })?;
    if !settings::remote_hosts_beta_enabled() {
        return Err("turn on Remote hosts in Settings › Beta features first".into());
    }
    Ok(ExecutionLocation::RemoteHost(host.id))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum HostSource {
    Registered,
    SshConfig,
}

#[derive(serde::Deserialize)]
struct HostQuery {
    source: Option<HostSource>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum HostList {
    Registered(Vec<RemoteHostDetails>),
    Candidates(Vec<SshHostCandidate>),
}

/// GET /rpc/remote-hosts?source=ssh_config only reads local files.
/// In particular, opening the candidate picker never probes the hosts.
async fn list(
    State(state): State<AppState>,
    Query(query): Query<HostQuery>,
) -> Result<Json<HostList>, ApiError> {
    let hosts = state.runtime().remote_hosts();
    let records = hosts.list().map_err(bad_request)?;
    if matches!(query.source, Some(HostSource::SshConfig)) {
        require_beta()?;
        let candidates = tokio::task::spawn_blocking(move || {
            local_runtime::remote_host::ssh::candidates(&records)
        })
        .await
        .map_err(|e| bad_request(e.into()))?
        .map_err(bad_request)?;
        return Ok(Json(HostList::Candidates(candidates)));
    }
    let details = futures::future::join_all(records.iter().map(|h| hosts.details(h))).await;
    Ok(Json(HostList::Registered(details)))
}

async fn add(
    State(state): State<AppState>,
    Json(body): Json<AddRemoteHostRequest>,
) -> Result<Json<RemoteHostDetails>, ApiError> {
    require_beta()?;
    let hosts = state.runtime().remote_hosts();
    let host = body.host;
    match body.protocol {
        RemoteHostProtocol::Ssh => {
            if !host.key.is_empty() {
                return Err(ApiError::BadRequest(
                    "SSH hosts do not use an API key".into(),
                ));
            }
            hosts
                .add_ssh(&host.name, &host.base_url, body.ssh)
                .await
                .map(Json)
                .map_err(bad_request)
        }
        RemoteHostProtocol::HermesApi => {
            let host = hosts
                .add(&host.name, &host.base_url, &host.key)
                .await
                .map_err(bad_request)?;
            Ok(Json(RemoteHostDetails {
                host,
                ssh: None,
                environment: None,
            }))
        }
    }
}

async fn update(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateRemoteHostRequest>,
) -> Result<Json<RemoteHostDetails>, ApiError> {
    require_beta()?;
    let hosts = state.runtime().remote_hosts();
    let id = RemoteHostId::from_uuid(id);
    if hosts.get(id).map_err(bad_request)?.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(Json(
        hosts.update_details(id, body).await.map_err(bad_request)?,
    ))
}

/// Removing a host leaves its sessions; their next turn fails visibly.
async fn remove(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let hosts = state.runtime().remote_hosts();
    let id = RemoteHostId::from_uuid(id);
    if hosts.get(id).map_err(bad_request)?.is_none() {
        return Err(ApiError::NotFound);
    }
    hosts.remove(id).await.map_err(bad_request)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn check(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<RemoteHostProbe>, ApiError> {
    let hosts = state.runtime().remote_hosts();
    let host = hosts
        .get(RemoteHostId::from_uuid(id))
        .map_err(bad_request)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(hosts.probe(&host).await))
}

/// Whether a running remote turn still has the host's event stream. 404
/// when the run is not a running remote turn.
async fn turn_connection(
    State(state): State<AppState>,
    Path(run_id): Path<Uuid>,
) -> Result<Json<RemoteTurnConnection>, ApiError> {
    let since = state
        .runtime()
        .remote_turn_disconnected_since(run_id)
        .await
        .ok_or(ApiError::NotFound)?;
    Ok(Json(RemoteTurnConnection {
        connected: since.is_none(),
        disconnected_since: since,
    }))
}

/// The composer's Reconnect: poll the host now instead of after the backoff.
async fn reconnect(
    State(state): State<AppState>,
    Path(run_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    if state.runtime().reconnect_remote_turn(run_id).await {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Method, Request},
    };
    use serde_json::{json, Value};
    use tower::ServiceExt;

    use super::StatusCode;
    use crate::{routes, test_support};

    async fn call(
        app: &test_support::TestApp,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        let body = match body {
            Some(body) => {
                request = request.header("content-type", "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = routes::api_router(app.state.clone())
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn the_routes_add_list_change_check_and_remove_hosts() {
        let _beta = test_support::remote_hosts_beta(true).await;
        let app = test_support::app().await;
        app.isolate_remote_hosts();
        let host = test_support::fake_remote_host("sk-route", "done").await;

        let (status, listed) = call(&app, Method::GET, "/rpc/remote-hosts", None).await;
        assert_eq!((status, listed), (StatusCode::OK, json!([])));

        let (status, wrong) = call(
            &app,
            Method::POST,
            "/rpc/remote-hosts",
            Some(json!({"name": "ops-box", "base_url": host, "key": "sk-wrong"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");

        let (status, added) = call(
            &app,
            Method::POST,
            "/rpc/remote-hosts",
            Some(json!({"name": "ops-box", "base_url": host, "key": "sk-route"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{added}");
        assert_eq!(added["status"], "connected");
        assert_eq!(added["protocol"], "hermes_api");
        assert!(added.get("key").is_none(), "the key is never echoed");
        let id = added["id"].as_str().unwrap().to_string();

        let (_, listed) = call(&app, Method::GET, "/rpc/remote-hosts", None).await;
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["status"], "connected");
        assert_eq!(listed[0]["enabled"], true);

        let (status, changed) = call(
            &app,
            Method::PATCH,
            &format!("/rpc/remote-hosts/{id}"),
            Some(json!({"enabled": false, "name": "ops"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(
            (&changed["enabled"], &changed["name"]),
            (&json!(false), &json!("ops"))
        );

        let (status, checked) = call(
            &app,
            Method::POST,
            &format!("/rpc/remote-hosts/{id}/check"),
            None,
        )
        .await;
        assert_eq!(
            (status, checked),
            (StatusCode::OK, json!({"status": "connected"}))
        );

        let (status, _) = call(
            &app,
            Method::DELETE,
            &format!("/rpc/remote-hosts/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, listed) = call(&app, Method::GET, "/rpc/remote-hosts", None).await;
        assert_eq!(listed, json!([]));
        for (method, path) in [
            (Method::DELETE, format!("/rpc/remote-hosts/{id}")),
            (Method::POST, format!("/rpc/remote-hosts/{id}/check")),
            (Method::GET, format!("/rpc/remote-hosts/turns/{id}")),
            (
                Method::POST,
                format!("/rpc/remote-hosts/turns/{id}/reconnect"),
            ),
        ] {
            let (status, _) = call(&app, method.clone(), &path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn ssh_requests_reject_options_and_never_fall_back_to_http() {
        let _beta = test_support::remote_hosts_beta(true).await;
        let app = test_support::app().await;
        app.isolate_remote_hosts();
        let path = "/rpc/remote-hosts";
        for body in [
            json!({"name":"box","protocol":"ssh","base_url":"-oProxyCommand=true"}),
            json!({"name":"box","protocol":"ssh","base_url":"box","key":"unused"}),
            json!({"name":"box","base_url":"https://box"}),
        ] {
            let (status, _) = call(&app, Method::POST, path, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let (status, hosts) = call(&app, Method::GET, path, None).await;
        assert_eq!((status, hosts), (StatusCode::OK, json!([])));
        let (status, candidates) = call(
            &app,
            Method::GET,
            "/rpc/remote-hosts?source=ssh_config",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(candidates.is_array());
    }

    #[tokio::test]
    async fn hosts_and_host_sessions_need_the_beta() {
        let _beta = test_support::remote_hosts_beta(false).await;
        let app = test_support::app().await;
        app.isolate_remote_hosts();
        let (status, _) = call(
            &app,
            Method::POST,
            "/rpc/remote-hosts",
            Some(json!({"name": "box", "base_url": "http://127.0.0.1:9", "key": "k"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let project = app.project("beta").await;
        let (status, refused) = call(
            &app,
            Method::POST,
            "/rpc/executions/claude",
            Some(json!({
                "prompt": "hi",
                "workspace_path": project.git_repo_path,
                "execution_location": format!("host:{}", uuid::Uuid::new_v4()),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let (status, _) = call(&app, Method::GET, "/rpc/remote-hosts", None).await;
        assert_eq!(status, StatusCode::OK, "listing works with the beta off");
    }

    #[tokio::test]
    async fn the_session_location_route_names_the_host_and_refuses_moves_to_it() {
        let app = test_support::app().await;
        let project = app.project("located").await;
        let task = app.task(&project, "on a host").await;
        let host = server_contract::RemoteHostId::from_uuid(uuid::Uuid::from_u128(4));
        db::models::SessionLocation::choose(
            app.pool(),
            task.id,
            server_contract::ExecutionLocation::RemoteHost(host),
        )
        .await
        .unwrap();
        let (status, located) = call(
            &app,
            Method::GET,
            &format!("/rpc/cloud/sessions/{}", task.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            located,
            json!({"location": "host:00000000-0000-0000-0000-000000000004"})
        );
        let (status, _) = call(
            &app,
            Method::POST,
            &format!("/rpc/cloud/sessions/{}/location", task.id),
            Some(json!({"location": "cloud"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &app,
            Method::POST,
            &format!("/rpc/cloud/sessions/{}/location", task.id),
            Some(json!({"location": "elsewhere"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
