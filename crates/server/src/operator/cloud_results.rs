//! A cloud turn's result that came back to a checkout which changed while
//! the turn ran: what each side changed, and the choice about it.

use axum::{
    extract::{Path, State},
    Extension, Json,
};
use db::models::CloudTurn;
use local_runtime::CloudResultChoice;
use runtime::container::ContainerError;
use server_contract::operator::api::{
    CloudChoice, CloudResolved, CloudResultView, ResolveCloudResult,
};

use super::{selectors, views::session_ref, Caller, V1Error, V1Result, V1};
use crate::AppState;

fn refused(err: ContainerError) -> V1Error {
    match err {
        ContainerError::BadRequest(message) => V1Error::invalid(message),
        other => V1Error::new(
            server_contract::operator::ErrorCode::Internal,
            other.to_string(),
        ),
    }
}

fn nothing_waiting(selector: &str) -> V1Error {
    V1Error::not_found(format!("cloud result waiting in session {selector}"))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(selector): Path<String>,
) -> V1Result<CloudResultView> {
    let task = selectors::session(state.pool(), caller, &selector).await?;
    let turn = CloudTurn::waiting(state.pool(), task.id)
        .await?
        .ok_or_else(|| nothing_waiting(&selector))?;
    let changes = state
        .runtime()
        .cloud_result_changes(turn.task_run_id)
        .await
        .map_err(refused)?;
    Ok(V1(CloudResultView {
        session: session_ref(&task),
        turn: turn.task_run_id,
        result_files: changes.result,
        local_files: changes.local,
    }))
}

/// Carry out the choice about the waiting result the caller read: a choice
/// never lands on a newer result than the one `turn` names.
pub(crate) async fn resolve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(selector): Path<String>,
    Json(body): Json<ResolveCloudResult>,
) -> V1Result<CloudResolved> {
    let task = selectors::session(state.pool(), caller, &selector).await?;
    let waiting = CloudTurn::waiting(state.pool(), task.id).await?;
    if waiting.map(|turn| turn.task_run_id) != Some(body.turn) {
        return Err(V1Error::invalid(
            "that cloud result is no longer waiting; read the session's result again",
        )
        .with_next(format!("chro session result {selector}")));
    }
    let choice = match body.choice {
        CloudChoice::Merge => CloudResultChoice::Merge,
        CloudChoice::Replace => CloudResultChoice::Replace,
        CloudChoice::Keep => CloudResultChoice::Keep,
    };
    let runtime = state.runtime().clone();
    let resolution =
        tokio::spawn(async move { runtime.resolve_cloud_result(body.turn, choice).await })
            .await
            .map_err(|err| {
                V1Error::new(
                    server_contract::operator::ErrorCode::Internal,
                    err.to_string(),
                )
            })?
            .map_err(refused)?;
    Ok(V1(CloudResolved {
        outcome: serde_json::to_value(resolution.outcome)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        conflicts: resolution.conflicts,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::operator::ErrorCode;

    #[tokio::test]
    async fn a_waiting_result_shows_both_sides_and_takes_one_choice() {
        use local_runtime::cloud::checkout;
        let app = crate::test_support::app().await;
        let project = app.project("cloudy").await;
        let repo = std::path::PathBuf::from(&project.git_repo_path);
        let task = app.task(&project, "in the cloud").await;
        let mut run = db::models::TaskRun::new_local(task.id, None);
        run.status = db::types::RunStatus::Completed;
        run.workspace_path = Some(project.git_repo_path.clone());
        run.insert(app.pool()).await.unwrap();

        let start = checkout::capture(&repo).await.unwrap();
        std::fs::write(repo.join("from-cloud.txt"), "cloud\n").unwrap();
        let result = checkout::capture(&repo).await.unwrap();
        checkout::restore(&repo, &start, "refs/test").await.unwrap();
        std::fs::write(repo.join("from-here.txt"), "local\n").unwrap();
        CloudTurn::start(
            app.pool(),
            run.id,
            task.id,
            &serde_json::to_string(&start).unwrap(),
        )
        .await
        .unwrap();
        CloudTurn::finish(
            app.pool(),
            run.id,
            Some(&serde_json::to_string(&result).unwrap()),
            db::models::CloudTurnOutcome::Diverged,
        )
        .await
        .unwrap();

        let V1(view) = show(
            State(app.state.clone()),
            Extension(Caller::User),
            Path(task.id.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(view.turn, run.id);
        assert_eq!(view.result_files, ["from-cloud.txt"]);
        assert_eq!(view.local_files, ["from-here.txt"]);

        let V1(resolved) = resolve(
            State(app.state.clone()),
            Extension(Caller::User),
            Path(task.id.to_string()),
            Json(ResolveCloudResult {
                turn: run.id,
                choice: CloudChoice::Keep,
            }),
        )
        .await
        .unwrap();
        assert_eq!(resolved.outcome, "kept");
        assert!(repo.join("from-here.txt").exists());
        let gone = show(
            State(app.state.clone()),
            Extension(Caller::User),
            Path(task.id.to_string()),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(gone.0.code, ErrorCode::NotFound, "a choice is made once");
    }

    #[tokio::test]
    async fn a_session_with_no_waiting_result_says_so_and_refuses_a_choice() {
        let app = crate::test_support::app().await;
        let project = app.project("cloudless").await;
        let task = app.task(&project, "local").await;
        let missing = show(
            State(app.state.clone()),
            Extension(Caller::User),
            Path(task.id.to_string()),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(missing.0.code, ErrorCode::NotFound);

        let stale = resolve(
            State(app.state.clone()),
            Extension(Caller::User),
            Path(task.id.to_string()),
            Json(ResolveCloudResult {
                turn: uuid::Uuid::new_v4(),
                choice: CloudChoice::Keep,
            }),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(stale.0.code, ErrorCode::InvalidRequest);
        assert!(stale.0.next[0].starts_with("chro session result"));
    }
}
