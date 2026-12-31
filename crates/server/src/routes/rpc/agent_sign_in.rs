//! The agent sign-in of a cloud machine, as the desktop drives it through the
//! instance gateway. See [`crate::agent_sign_in`].
use axum::{
    extract::{Path, State},
    routing::{get, post},
    Json, Router,
};
use server_contract::AgentSignInCodeRequest as Code;

use server_contract::{AgentSignInFlowResponse, AgentSignInStatusResponse, EmptyResponse};

use crate::agent_sign_in::{Agent, SignInError};
use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/agent-sign-in/:agent/start", post(start))
        .route("/agent-sign-in/:agent/code", post(code))
        .route("/agent-sign-in/:agent/cancel", post(cancel))
        .route_layer(axum::middleware::from_fn(super::cloud::desktop_only))
        .route("/agent-sign-in", get(status))
}

fn agent(name: &str) -> Result<Agent, ApiError> {
    Agent::parse(name).ok_or_else(|| ApiError::BadRequest(format!("Unknown agent: {name}")))
}

fn refused(error: SignInError) -> ApiError {
    match error {
        SignInError::Disabled => ApiError::NotFound,
        other => ApiError::BadRequest(other.to_string()),
    }
}

async fn status(
    State(state): State<AppState>,
) -> Result<Json<AgentSignInStatusResponse>, ApiError> {
    let agents = state.agent_sign_ins.status().await.map_err(refused)?;
    Ok(Json(AgentSignInStatusResponse {
        agents: super::wire::response(agents)?,
    }))
}

async fn start(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<AgentSignInFlowResponse>, ApiError> {
    let flow = state
        .agent_sign_ins
        .start(agent(&name)?)
        .await
        .map_err(refused)?;
    Ok(Json(AgentSignInFlowResponse {
        flow: super::wire::response(flow)?,
    }))
}

async fn code(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Code>,
) -> Result<Json<AgentSignInFlowResponse>, ApiError> {
    let flow = state
        .agent_sign_ins
        .submit_code(agent(&name)?, &body.code)
        .await
        .map_err(refused)?;
    Ok(Json(AgentSignInFlowResponse {
        flow: super::wire::response(flow)?,
    }))
}

async fn cancel(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<EmptyResponse>, ApiError> {
    state
        .agent_sign_ins
        .cancel(agent(&name)?)
        .await
        .map_err(refused)?;
    Ok(Json(EmptyResponse {}))
}
