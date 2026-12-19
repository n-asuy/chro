//! `/v1/automations`: scheduled automations for the CLI. A thin layer over
//! [`AutomationService`]; the app's UI uses the `/rpc/automations` twin.

use axum::{
    extract::{Path, State},
    Extension, Json,
};
use db::models::{AutomationNotify, AutomationRun, TaskRecord};
use local_runtime::automations::{
    self, AutomationService, AutomationView as RuntimeView, CreateAutomation,
    UpdateAutomation as RuntimeUpdate,
};
use server_contract::operator::{
    api::{
        AgentChoice, AutomationDetail, AutomationList, AutomationRemoved, AutomationRunView,
        AutomationSchedule, AutomationView, NewAutomation, UpdateAutomation,
    },
    ErrorBody, ErrorCode,
};
use server_contract::{BaseCodingAgent, ExecutorProfileId};
use sqlx::{Pool, Sqlite};
use uuid::Uuid;

use super::{
    selectors, sessions::executor_profile, views::session_ref, Caller, V1Error, V1Result, V1,
};
use crate::AppState;

const MIN_PREFIX: usize = 3;

fn schedule_in(schedule: AutomationSchedule) -> Result<automations::Schedule, V1Error> {
    serde_json::to_value(schedule)
        .and_then(serde_json::from_value)
        .map_err(|err| V1Error::invalid(format!("schedule: {err}")))
}

fn schedule_out(schedule: &automations::Schedule) -> AutomationSchedule {
    serde_json::to_value(schedule)
        .and_then(serde_json::from_value)
        .expect("the runtime and wire schedules share one shape")
}

fn notify_in(text: &str) -> Result<AutomationNotify, V1Error> {
    serde_json::from_value(serde_json::Value::String(text.trim().to_ascii_lowercase())).map_err(
        |_| {
            V1Error::invalid(format!(
                "unknown notify '{text}'; use reported, always, failed, or never"
            ))
        },
    )
}

fn wire_name<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn agent_choice(profile: Option<&ExecutorProfileId>) -> AgentChoice {
    let Some(profile) = profile else {
        return AgentChoice::default();
    };
    let agent = match profile.executor {
        BaseCodingAgent::ClaudeCode => "claude".to_string(),
        BaseCodingAgent::Codex => "codex".to_string(),
        BaseCodingAgent::Pi => "pi".to_string(),
        BaseCodingAgent::Antigravity => "antigravity".to_string(),
        BaseCodingAgent::Hermes => "hermes".to_string(),
        #[allow(unreachable_patterns)]
        other => format!("{other:?}").to_ascii_lowercase(),
    };
    AgentChoice {
        agent: Some(agent),
        model: profile.model.clone(),
        effort: profile.reasoning_effort.as_ref().map(wire_name),
    }
}

async fn session_of(
    pool: &Pool<Sqlite>,
    id: Option<Uuid>,
) -> Option<server_contract::operator::api::SessionRef> {
    let id = id?;
    TaskRecord::find_by_id(pool, id)
        .await
        .ok()
        .flatten()
        .map(|t| session_ref(&t))
}

async fn run_view(pool: &Pool<Sqlite>, run: &AutomationRun) -> AutomationRunView {
    AutomationRunView {
        id: run.id,
        scheduled_for: run.scheduled_for,
        trigger: wire_name(&run.trigger),
        outcome: wire_name(&run.outcome),
        session: session_of(pool, run.session_id).await,
        detail: run.detail.clone(),
    }
}

async fn wire_view(pool: &Pool<Sqlite>, view: &RuntimeView) -> AutomationView {
    let last_run = match &view.last_run {
        Some(run) => Some(run_view(pool, run).await),
        None => None,
    };
    AutomationView {
        id: view.id,
        name: view.name.clone(),
        project: view.project_name.clone(),
        prompt: view.prompt.clone(),
        schedule: schedule_out(&view.schedule),
        timezone: view.timezone.clone(),
        agent: agent_choice(view.executor_profile.as_ref()),
        reuse_session: view.reuse_session,
        use_worktree: view.use_worktree,
        session: session_of(pool, view.session_id).await,
        precheck: view.precheck_command.clone(),
        notify: wire_name(&view.notify),
        enabled: view.enabled,
        completed: view.completed,
        next_run_at: view.next_run_at,
        last_run,
    }
}

/// An automation by full id, a unique id prefix of at least three
/// characters, or its exact name.
async fn select(state: &AppState, selector: &str) -> Result<Uuid, V1Error> {
    let list = AutomationService::new(state.runtime()).list().await?;
    let wanted = selector.trim();
    if let Ok(id) = Uuid::parse_str(wanted) {
        if list.automations.iter().any(|a| a.id == id) {
            return Ok(id);
        }
    }
    let lower = wanted.to_ascii_lowercase();
    let mut matches: Vec<&RuntimeView> = list
        .automations
        .iter()
        .filter(|a| a.name == wanted)
        .collect();
    if matches.is_empty() && lower.len() >= MIN_PREFIX {
        matches = list
            .automations
            .iter()
            .filter(|a| a.id.to_string().starts_with(&lower))
            .collect();
    }
    match matches.as_slice() {
        [] => {
            Err(V1Error::not_found(format!("automation {wanted}"))
                .with_next("chro automation list"))
        }
        [one] => Ok(one.id),
        many => Err(V1Error::from(
            ErrorBody::new(
                ErrorCode::Ambiguous,
                format!("{wanted} matches more than one automation"),
            )
            .with_candidates(many.iter().map(|a| a.id.to_string()).collect()),
        )),
    }
}

pub(crate) async fn list(State(state): State<AppState>) -> V1Result<AutomationList> {
    let list = AutomationService::new(state.runtime()).list().await?;
    let mut automations = Vec::with_capacity(list.automations.len());
    for view in &list.automations {
        automations.push(wire_view(state.pool(), view).await);
    }
    Ok(V1(AutomationList { automations }))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<AutomationDetail> {
    let id = select(&state, &selector).await?;
    let detail = AutomationService::new(state.runtime()).detail(id).await?;
    let mut runs = Vec::with_capacity(detail.runs.len());
    for run in &detail.runs {
        runs.push(run_view(state.pool(), run).await);
    }
    Ok(V1(AutomationDetail {
        automation: wire_view(state.pool(), &detail.automation).await,
        runs,
    }))
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<NewAutomation>,
) -> V1Result<AutomationView> {
    let project = selectors::project_ensuring(state.runtime(), &body.project).await?;
    let session_id = match body.session.as_deref() {
        Some(selector) => Some(selectors::session(state.pool(), caller, selector).await?.id),
        None => None,
    };
    let input = CreateAutomation {
        project_id: project.id,
        prompt: body.prompt,
        schedule: schedule_in(body.schedule)?,
        timezone: body.timezone.unwrap_or_else(automations::local_timezone),
        name: body.name,
        executor_profile: executor_profile(&state, &body.agent).await?,
        use_worktree: body.worktree,
        reuse_session: Some(!body.new_session_each_run),
        session_id,
        precheck_command: body.precheck,
        precheck_timeout_secs: None,
        notify: body.notify.as_deref().map(notify_in).transpose()?,
        missed_run_grace_minutes: None,
        enabled: Some(!body.disabled),
    };
    let view = AutomationService::new(state.runtime())
        .create(input)
        .await?;
    Ok(V1(wire_view(state.pool(), &view).await))
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(selector): Path<String>,
    Json(body): Json<UpdateAutomation>,
) -> V1Result<AutomationView> {
    let id = select(&state, &selector).await?;
    let executor_profile = match &body.agent {
        Some(choice) => Some(executor_profile(&state, choice).await?),
        None => None,
    };
    let input = RuntimeUpdate {
        name: body.name,
        prompt: body.prompt,
        schedule: body.schedule.map(schedule_in).transpose()?,
        timezone: body.timezone,
        executor_profile,
        precheck_command: body.precheck.map(|p| (!p.trim().is_empty()).then_some(p)),
        notify: body.notify.as_deref().map(notify_in).transpose()?,
        enabled: body.enabled,
        ..RuntimeUpdate::default()
    };
    let view = AutomationService::new(state.runtime())
        .update(id, input)
        .await?;
    Ok(V1(wire_view(state.pool(), &view).await))
}

pub(crate) async fn run(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<AutomationRunView> {
    let id = select(&state, &selector).await?;
    let runtime = state.runtime().clone();
    let run = tokio::spawn(async move { AutomationService::new(&runtime).run_now(id).await })
        .await
        .map_err(|err| {
            V1Error::new(ErrorCode::Internal, format!("run failed to start: {err}"))
        })??;
    Ok(V1(run_view(state.pool(), &run).await))
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Path(selector): Path<String>,
) -> V1Result<AutomationRemoved> {
    let id = select(&state, &selector).await?;
    AutomationService::new(state.runtime()).delete(id).await?;
    Ok(V1(AutomationRemoved { id }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_and_runtime_schedules_convert_both_ways() {
        for schedule in [
            AutomationSchedule::Interval { minutes: 30 },
            AutomationSchedule::Weekdays {
                time: "09:00".into(),
            },
            AutomationSchedule::Weekly {
                weekday: 5,
                time: "18:30".into(),
            },
            AutomationSchedule::Custom {
                rrule: "FREQ=MONTHLY;BYMONTHDAY=1".into(),
            },
        ] {
            let runtime = schedule_in(schedule.clone()).unwrap();
            assert_eq!(schedule_out(&runtime), schedule);
        }
    }

    #[test]
    fn notify_names_are_checked() {
        assert_eq!(notify_in("Failed").unwrap(), AutomationNotify::Failed);
        assert_eq!(
            notify_in("loud").unwrap_err().0.code,
            ErrorCode::InvalidRequest
        );
    }
}
