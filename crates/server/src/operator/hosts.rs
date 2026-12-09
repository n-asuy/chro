//! Remote hosts sessions can be delegated to (Settings › Connections).

use axum::{
    extract::{Path, State},
    Json,
};
use server_contract::{
    operator::api::{HostList, HostRemoved, HostView, NewHost, UpdateHost},
    RemoteHost, UpdateRemoteHost,
};

use super::{V1Error, V1Result, V1};
use crate::AppState;

fn view(host: RemoteHost) -> HostView {
    HostView {
        id: host.id.into_uuid(),
        name: host.name,
        url: host.base_url,
        enabled: host.enabled,
        status: serde_json::to_value(host.status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
    }
}

fn refused(err: anyhow::Error) -> V1Error {
    V1Error::invalid(err.to_string())
}

async fn record(
    state: &AppState,
    selector: &str,
) -> Result<local_runtime::remote_host::RemoteHostRecord, V1Error> {
    state
        .runtime()
        .remote_hosts()
        .find(selector)
        .map_err(refused)?
        .ok_or_else(|| V1Error::not_found(format!("remote host named '{selector}'")))
}

pub(crate) async fn list(State(state): State<AppState>) -> V1Result<HostList> {
    let hosts = state
        .runtime()
        .remote_hosts()
        .list_with_status()
        .await
        .map_err(refused)?;
    Ok(V1(HostList {
        hosts: hosts.into_iter().map(view).collect(),
    }))
}

/// The host is probed with the key before it is saved; the key goes to the
/// OS keychain.
pub(crate) async fn add(
    State(state): State<AppState>,
    Json(body): Json<NewHost>,
) -> V1Result<HostView> {
    crate::routes::rpc::remote_hosts::require_beta()?;
    let host = state
        .runtime()
        .remote_hosts()
        .add(&body.name, &body.url, &body.key)
        .await
        .map_err(refused)?;
    Ok(V1(view(host)))
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(selector): Path<String>,
    Json(body): Json<UpdateHost>,
) -> V1Result<HostView> {
    crate::routes::rpc::remote_hosts::require_beta()?;
    let host = record(&state, &selector).await?;
    let updated = state
        .runtime()
        .remote_hosts()
        .update(
            host.id,
            UpdateRemoteHost {
                name: body.name,
                base_url: body.url,
                key: body.key,
                enabled: body.enabled,
            },
        )
        .await
        .map_err(refused)?;
    Ok(V1(view(updated)))
}

/// Sessions on the host stay; their next turn fails visibly.
pub(crate) async fn remove(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<HostRemoved> {
    let host = record(&state, &selector).await?;
    state
        .runtime()
        .remote_hosts()
        .remove(host.id)
        .await
        .map_err(refused)?;
    Ok(V1(HostRemoved {
        id: host.id.into_uuid(),
    }))
}

/// Probe the host now.
pub(crate) async fn check(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<HostView> {
    let host = record(&state, &selector).await?;
    let status = state.runtime().remote_hosts().status(&host).await;
    Ok(V1(view(host.with_status(status))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use server_contract::operator::ErrorCode;

    #[tokio::test]
    async fn hosts_are_added_checked_and_removed_by_name() {
        let _beta = test_support::remote_hosts_beta(true).await;
        let app = test_support::app().await;
        app.isolate_remote_hosts();
        let url = test_support::fake_remote_host("sk-cli", "ok").await;
        let V1(added) = add(
            State(app.state.clone()),
            Json(NewHost {
                name: "ops-box".into(),
                url,
                key: "sk-cli".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(added.status, "connected");

        let V1(checked) = check(State(app.state.clone()), Path("OPS-BOX".into()))
            .await
            .unwrap();
        assert_eq!(checked.id, added.id);
        let V1(off) = update(
            State(app.state.clone()),
            Path("ops-box".into()),
            Json(UpdateHost {
                enabled: Some(false),
                ..UpdateHost::default()
            }),
        )
        .await
        .unwrap();
        assert!(!off.enabled);
        let V1(listed) = list(State(app.state.clone())).await.unwrap();
        assert_eq!(listed.hosts.len(), 1);
        assert_eq!(listed.hosts[0].url, added.url);

        let V1(removed) = remove(State(app.state.clone()), Path("ops-box".into()))
            .await
            .unwrap();
        assert_eq!(removed.id, added.id);
        let missing = remove(State(app.state.clone()), Path("ops-box".into()))
            .await
            .err()
            .unwrap();
        assert_eq!(missing.0.code, ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn adding_a_host_needs_the_beta() {
        let _beta = test_support::remote_hosts_beta(false).await;
        let app = test_support::app().await;
        app.isolate_remote_hosts();
        let refused = add(
            State(app.state.clone()),
            Json(NewHost {
                name: "box".into(),
                url: "http://127.0.0.1:9".into(),
                key: "k".into(),
            }),
        )
        .await
        .err()
        .unwrap();
        assert!(refused.0.message.contains("Beta features"));
    }
}
