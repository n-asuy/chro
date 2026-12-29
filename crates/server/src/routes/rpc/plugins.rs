//! Owner RPCs mounted under the authenticated app router only.
use crate::{ApiError, AppState};
use axum::{
    extract::{rejection::JsonRejection, Path, State},
    routing::{get, post},
    Json, Router,
};
use local_runtime::{
    credentials::KeychainCredentials,
    plugins::{self, Change},
};
use server_contract::plugins::*;
use uuid::Uuid;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/plugins/:project_id", get(list))
        .route("/plugins/trust", post(trust))
        .route("/plugins/enabled", post(enabled))
        .route("/plugins/settings", post(settings))
        .route("/plugins/secret", post(secret))
        .route("/plugins/try", post(dry_run))
}
async fn list(
    State(state): State<AppState>,
    Path(project): Path<Uuid>,
) -> Result<Json<PluginList>, ApiError> {
    Ok(Json(plugins::list(state.pool(), project).await?))
}
async fn change(
    state: AppState,
    revision: PluginRevision,
    operation: Change,
) -> Result<Json<PluginView>, ApiError> {
    Ok(Json(
        plugins::update(
            state.pool(),
            revision,
            operation,
            env!("CARGO_PKG_VERSION"),
            std::sync::Arc::new(KeychainCredentials),
        )
        .await?,
    ))
}
async fn trust(
    State(state): State<AppState>,
    Json(body): Json<PluginRevision>,
) -> Result<Json<PluginView>, ApiError> {
    change(state, body, Change::Trust).await
}
async fn enabled(
    State(state): State<AppState>,
    Json(body): Json<SetPluginEnabled>,
) -> Result<Json<PluginView>, ApiError> {
    change(state, body.revision, Change::Enable(body.enabled)).await
}
async fn settings(
    State(state): State<AppState>,
    Json(body): Json<SavePluginSettings>,
) -> Result<Json<PluginView>, ApiError> {
    change(state, body.revision, Change::Settings(body.settings)).await
}
async fn secret(
    State(state): State<AppState>,
    body: Result<Json<SavePluginSecret>, JsonRejection>,
) -> Result<Json<PluginView>, ApiError> {
    let Json(body) = body.map_err(|_| ApiError::BadRequest("invalid credential request".into()))?;
    change(state, body.revision, Change::Secret(body.key, body.secret)).await
}
async fn dry_run(
    State(state): State<AppState>,
    Json(body): Json<TryPluginRules>,
) -> Result<Json<PolicyVerdict>, ApiError> {
    Ok(Json(
        plugins::decide(state.pool(), body.project_id.into(), &[body.action]).await?,
    ))
}
