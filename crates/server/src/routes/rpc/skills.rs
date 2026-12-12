//! Skill discovery endpoints.

pub(crate) use server_contract::{ListSkillsQuery, SkillsEnvelope};
use std::path::PathBuf;

use axum::{extract::Query, routing::get, Json, Router};

use skills::SkillRegistry;

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/skills", get(list_skills))
}

async fn list_skills(
    Query(query): Query<ListSkillsQuery>,
) -> Result<Json<SkillsEnvelope>, ApiError> {
    let workspace_path = query
        .workspace_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let skills = SkillRegistry::new()
        .list(workspace_path.as_deref())
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;

    Ok(Json(SkillsEnvelope {
        skills: super::wire::response(skills)?,
    }))
}
