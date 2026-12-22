//! Skill discovery endpoints.

pub(crate) use server_contract::{ListSkillsQuery, SkillsEnvelope};
use server_contract::{SkillDocument, SkillDocumentEnvelope, SkillDocumentQuery};
use std::path::PathBuf;

use axum::{
    extract::{Path, Query, State},
    routing::get,
    Json, Router,
};

use skills::{SkillError, SkillRegistry};

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/skills", get(list_skills))
        .route("/projects/:project_id/skill", get(read_skill))
        .route(
            "/projects/:project_id/skills/readable",
            get(readable_skills),
        )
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

/// The skills a reader may open for the project (`SkillRegistry::readable`):
/// summaries of the listed ones that pass the reader's checks and of the
/// user's linked packages. Never what the composer lists or sends.
async fn readable_skills(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<SkillsEnvelope>, ApiError> {
    let (_, workspace) = super::projects::resolve_project_path(&state, &project_id).await?;
    let skills =
        tokio::task::spawn_blocking(move || SkillRegistry::new().readable(Some(&workspace)))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))?
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(SkillsEnvelope {
        skills: super::wire::response(skills)?,
    }))
}

/// One registered skill's `SKILL.md`, read only. The project's checkout is
/// looked up here, never taken from the caller, so an id reaches the
/// project's own workspace skills and the user's skills and nothing else.
async fn read_skill(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    Query(query): Query<SkillDocumentQuery>,
) -> Result<Json<SkillDocumentEnvelope>, ApiError> {
    let (_, workspace) = super::projects::resolve_project_path(&state, &project_id).await?;
    let id = query.id;
    let document =
        tokio::task::spawn_blocking(move || SkillRegistry::new().document(Some(&workspace), &id))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))?
            .map_err(|error| match error {
                SkillError::SkillNotFound(_) => ApiError::NotFound,
                other => ApiError::BadRequest(other.to_string()),
            })?;
    Ok(Json(SkillDocumentEnvelope {
        skill: SkillDocument {
            summary: super::wire::response(document.summary)?,
            body: document.body,
            truncated: document.truncated,
        },
    }))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use serde_json::Value;
    use tower::ServiceExt;

    use crate::test_support;

    async fn get(app: &axum::Router, uri: &str) -> (u16, Value) {
        let response = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn a_projects_registered_skill_reads_and_nothing_else_does() {
        let test = test_support::app().await;
        let project = test.project("skills-repo").await;
        let root = std::path::PathBuf::from(&project.git_repo_path);
        let skill = root.join(".claude/skills/demo-review");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo-review\ndescription: Review a demo\n---\n# 手順\n本文。",
        )
        .unwrap();
        std::fs::write(root.join("README.md"), "# Not a skill").unwrap();
        let other = test.project("other-repo").await;
        let theirs = std::path::PathBuf::from(&other.git_repo_path).join(".claude/skills/ws-link");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("SKILL.md"), "# Another project's skill").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&theirs, root.join(".claude/skills/ws-link")).unwrap();
        let app = crate::routes::protected_routes().with_state(test.state.clone());
        let read = |project: &uuid::Uuid, id: &str| {
            format!(
                "/rpc/projects/{project}/skill?id={}",
                form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()
            )
        };

        let (status, body) = get(
            &app,
            &read(&project.id, "workspace:.claude/skills:demo-review"),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["skill"]["summary"]["name"], "demo-review");
        assert_eq!(body["skill"]["summary"]["source"], "workspace_claude");
        assert_eq!(body["skill"]["body"], "# 手順\n本文。");
        assert_eq!(body["skill"]["truncated"], false);

        let (status, readable) = get(
            &app,
            &format!("/rpc/projects/{}/skills/readable", project.id),
        )
        .await;
        assert_eq!(status, 200, "{readable}");
        let ids: Vec<&str> = readable["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .filter(|id| id.starts_with("workspace:"))
            .collect();
        assert_eq!(
            ids,
            ["workspace:.claude/skills:demo-review"],
            "a workspace link is not readable"
        );

        for id in [
            "workspace:.claude/skills:ws-link",
            "workspace:.claude/skills:../../README.md",
            "workspace:.claude/skills:missing",
            "README.md",
        ] {
            assert_eq!(get(&app, &read(&project.id, id)).await.0, 404, "{id}");
        }
        assert_eq!(
            get(
                &app,
                &read(&other.id, "workspace:.claude/skills:demo-review")
            )
            .await
            .0,
            404,
            "another project's checkout holds no such skill"
        );
        assert_eq!(
            get(
                &app,
                &read(
                    &uuid::Uuid::new_v4(),
                    "workspace:.claude/skills:demo-review"
                )
            )
            .await
            .0,
            404
        );
    }
}
