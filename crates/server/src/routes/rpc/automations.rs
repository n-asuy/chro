//! Scheduled automations (docs/20261129_automations-design.md, section 11).

use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use local_runtime::automations::AutomationService;
use server_contract::{
    Automation as AutomationView, AutomationDetail, AutomationList, AutomationRun,
    CreateAutomationRequest as CreateAutomation, UpdateAutomationRequest as UpdateAutomation,
};
use uuid::Uuid;

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/automations", get(list).post(create))
        .route("/automations/:id", get(detail).patch(update).delete(remove))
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
    Json(body): Json<CreateAutomation>,
) -> Result<Json<AutomationView>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime())
            .create(super::wire::request(body)?)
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
    Json(body): Json<UpdateAutomation>,
) -> Result<Json<AutomationView>, ApiError> {
    Ok(Json(super::wire::response(
        AutomationService::new(state.runtime())
            .update(id, super::wire::request(body)?)
            .await?,
    )?))
}

async fn remove(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    AutomationService::new(state.runtime()).delete(id).await?;
    Ok(StatusCode::NO_CONTENT)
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
}
