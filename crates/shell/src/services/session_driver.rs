use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use super::backend::Backend;
use backend_protocol::{ProjectId, RunId, StreamEvent, Task, TaskId, WorkspaceScope};
use futures::FutureExt as _;
use serde_json::Map;
use uuid::Uuid;

pub(super) use super::conversation_driver::extract_pending_question;
use super::conversation_driver::{
    apply_session_queue_command, create_prompt, ensure_task_follower, load_task_references,
    publish_prompt_failed, replay_historic_run_logs, run_prompt, sync_task_draft_followers,
    target_project,
};
#[cfg(test)]
pub(super) use super::conversation_driver::{
    consume_run_log_stream, prompt_message_request, task_drafts_from_document,
};
use super::repo_followers::{
    follow_cbase_repo_events, follow_cdp_browser, follow_gallery_repo_events,
    follow_open_document_repo_events, follow_review_repo_events, follow_run_diff_stream,
    ReviewEventFollower,
};
use super::request_handlers::{
    drain_integration_requests, drain_review_requests, drain_workspace_requests,
};
use super::{
    rt, ApprovalResponseResult, CdpBrowserSpec, ExecutorCatalogState, ProjectOpenResult,
    PromptDispatchResult, PromptDispatchStatus, QueuedPrompt, RunPromptRequest,
    SessionQueueCommandResult, SharedApiState, TaskForkResult, TaskPreviewContent, TaskTitleResult,
};

pub(super) struct CdpBrowserFollower {
    pub(super) spec: CdpBrowserSpec,
    pub(super) commands: rt::sync::mpsc::UnboundedSender<backend_protocol::BrowserInboundFrame>,
    pub(super) handle: rt::JoinHandle<()>,
}

struct GalleryEventFollower {
    generation: u64,
    handle: rt::JoinHandle<()>,
}

struct CbaseEventFollower {
    handle: rt::JoinHandle<()>,
}

/// Subscribe to the cross-project task stream and republish the projected
/// session list when its inputs or relative-time labels change. Unrelated
/// command/persistence wakeups do not rebuild the task projection.
///
/// Projects (for their names) are fetched once and refreshed when a task
/// references an unseen project; ids that stay missing after a refresh are
/// negatively cached so an orphaned task cannot trigger a refetch per event.
/// Sessions asked about per request; the server answers at most 200 by id.
const SESSION_CHECK_BATCH: usize = 200;

pub(super) async fn drive_session_list(
    client: Backend,
    host: super::backend_drivers::DriverHost,
    api: SharedApiState,
) {
    rt::run_scoped(drive_session_list_tracked(client, host, api)).await;
}

async fn drive_session_list_tracked(
    client: Backend,
    host: super::backend_drivers::DriverHost,
    api: SharedApiState,
) {
    rt::spawn(super::directory_map::drive(client.clone(), api.clone()));
    let gallery_video_thumbnail_slots = Arc::new(rt::sync::Semaphore::new(4));
    {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let (profile, pi_models, agent_models, antigravity_models) = futures::join!(
                client.executor_profile(),
                client.pi_models(),
                client.agent_models(false),
                client.antigravity_models()
            );
            match profile {
                Ok(envelope) => {
                    let pi_models = pi_models.unwrap_or_else(|error| {
                        tracing::warn!(target: "backend", %error, "pi model catalog load failed; using an empty provider list");
                        Vec::new()
                    });
                    let mut agent_models = agent_models
                        .unwrap_or_else(|_| server_contract::model_catalog::bundled_models());
                    agent_models.extend(antigravity_models.unwrap_or_default());
                    api.publish_executor_catalog(ExecutorCatalogState::Ready {
                        envelope,
                        pi_models,
                        agent_models,
                    });
                    if let Ok(models) = client.agent_models(true).await {
                        let mut models = models;
                        models.extend(client.antigravity_models().await.unwrap_or_default());
                        api.publish_agent_models(models);
                    }
                }
                Err(error) => {
                    tracing::warn!(target: "backend", %error, "executor profile load failed");
                    api.publish_executor_catalog(ExecutorCatalogState::Failed(error.to_string()));
                }
            }
        });
    }
    // These independent reads both gate task following. Start them together,
    // but keep UI-state publication before projects so persisted preferences
    // are available when the shell starts restoring a project.
    let ui_state = async {
        match client.get_ui_state_envelope().await {
            Ok(ui_state) => api.publish_ui_state_envelope(ui_state),
            Err(err) => {
                tracing::warn!(target: "backend", %err, "ui-state load failed; starting with an empty draft cache");
                api.publish_ui_state(Map::new());
            }
        }
    };
    api.mark_launch("projects_requested_ms");
    let ((), projects) = futures::join!(ui_state, client.list_projects());
    let projects_received = projects.is_ok();
    let mut projects = match projects {
        Ok(projects) => projects,
        Err(err) => {
            tracing::warn!(target: "backend", %err, "project list fetch failed");
            Vec::new()
        }
    };
    api.publish_projects(projects.clone());
    if projects_received {
        api.mark_launch("projects_received_ms");
    }
    let mut task_draft_followers: HashMap<ProjectId, rt::JoinHandle<()>> = HashMap::new();
    sync_task_draft_followers(&projects, &client, &api, &mut task_draft_followers);
    let mut stream = client.subscribe_tasks(None);
    let mut tasks: Vec<Task> = Vec::new();
    let mut known_missing: HashSet<ProjectId> = HashSet::new();
    let mut followers: HashMap<TaskId, rt::JoinHandle<()>> = HashMap::new();
    let mut review_followers: HashMap<backend_protocol::GitScope, ReviewEventFollower> =
        HashMap::new();
    let mut desired_review_scope = None;
    let mut run_diff_followers: HashMap<RunId, ReviewEventFollower> = HashMap::new();
    let mut desired_run_diff = None;
    let mut panel_diff_follower: Option<((RunId, server_contract::DiffScope), rt::JoinHandle<()>)> =
        None;
    let mut card_stats_followers: HashMap<RunId, rt::JoinHandle<()>> = HashMap::new();
    let mut cdp_browser_followers: HashMap<Uuid, CdpBrowserFollower> = HashMap::new();
    let mut gallery_event_followers: HashMap<WorkspaceScope, GalleryEventFollower> = HashMap::new();
    let mut cbase_event_followers: HashMap<ProjectId, CbaseEventFollower> = HashMap::new();
    let mut open_document_followers: HashMap<WorkspaceScope, rt::JoinHandle<()>> = HashMap::new();
    let mut workspace_tree_follower: Option<rt::JoinHandle<()>> = None;
    let mut attached_workspace_followers: HashMap<(WorkspaceScope, String), rt::JoinHandle<()>> =
        HashMap::new();
    let mut navigation = super::nav_projection::NavProjection::default();
    // Fast tick so a composer submission turns into a task without noticeable
    // lag; the created task then arrives back over the stream.
    let mut drain = rt::time::interval(Duration::from_millis(200));
    drain.set_missed_tick_behavior(rt::time::MissedTickBehavior::Delay);
    let mut ui_flush = rt::time::interval(Duration::from_millis(500));
    let mut ui_refresh = rt::time::interval(Duration::from_secs(2));
    ui_refresh.set_missed_tick_behavior(rt::time::MissedTickBehavior::Delay);
    ui_flush.set_missed_tick_behavior(rt::time::MissedTickBehavior::Delay);
    let ui_flush_notify = api.ui_flush_notify.clone();

    loop {
        futures::select! {
            event = stream.recv().fuse() => {
                let Some(event) = event else { break };
                let document = match event {
                    StreamEvent::Snapshot(doc) => { api.begin_task_stream_epoch();doc },
                    StreamEvent::Update(doc) => doc,
                    // Non-patch frames and disconnects don't change the list;
                    // reconnection is handled inside the stream.
                    _ => continue,
                };
                tasks = document.collection_as("tasks");
                navigation.invalidate();
                api.publish_tasks(tasks.clone());

                let unknown: Vec<ProjectId> = tasks
                    .iter()
                    .map(|task| task.project_id)
                    .filter(|id| {
                        !projects.iter().any(|p| &p.id == id) && !known_missing.contains(id)
                    })
                    .collect();
                if !unknown.is_empty() {
                    match client.list_projects().await {
                        Ok(refreshed) => {
                            projects = refreshed;
                            api.publish_projects(projects.clone());
                            sync_task_draft_followers(
                                &projects,
                                &client,
                                &api,
                                &mut task_draft_followers,
                            );
                            for id in unknown {
                                if !projects.iter().any(|p| p.id == id) {
                                    known_missing.insert(id);
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(target: "backend", %err, "project list refresh failed")
                        }
                    }
                }
            }
            _ = ui_refresh.tick().fuse() => {
                flush_pending_ui_state(&client, &api).await;
                if let Ok(ui_state) = client.get_ui_state_envelope().await {
                    api.publish_ui_state_envelope(ui_state);
                }
            }
            _ = ui_flush.tick().fuse() => {
                flush_pending_ui_state(&client, &api).await;
            }
            // A flush request also starts queued file saves at once instead
            // of on the next drain tick: a closing window waits on both.
            () = ui_flush_notify.notified().fuse() => {
                flush_pending_ui_state(&client, &api).await;
                let wanted_panel = api.panel_diff_scope();
                if panel_diff_follower.as_ref().map(|(key,_)| *key) != wanted_panel {
                    if let Some((_,handle)) = panel_diff_follower.take() { handle.abort(); }
                    if let Some((run,scope)) = wanted_panel {
                        panel_diff_follower=Some(((run,scope),super::card_stats::follow_panel(client.clone(),api.clone(),run,scope)));
                    }
                }
                let card_runs=api.card_stats_runs();
                card_stats_followers.retain(|run,handle| {if card_runs.contains(run) && !handle.is_finished(){true}else{handle.abort();false}});
                for run in card_runs {card_stats_followers.entry(run).or_insert_with(||super::card_stats::follow(client.clone(),api.clone(),run));}
                api.flush_task_icons(&client).await;
                drain_workspace_requests(&client, &host, &api).await;
            }
            // Act on the shell's composer submissions and session selection.
            _ = drain.tick().fuse() => {
                for (project_id, badge_color) in api.drain_project_badge_colors() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        match client.set_project_badge_color(project_id, badge_color).await {
                            Ok(project) => api.publish_project_record(project),
                            Err(error) => tracing::warn!(
                                target: "backend",
                                %project_id,
                                %error,
                                "project badge color update failed"
                            ),
                        }
                    });
                }
                for (scope, paths) in api.drain_path_probes(rt::time::now()) {
                    for paths in paths.chunks(256) {
                        let paths = paths.to_vec();
                        let client = client.clone();
                        let api = api.clone();
                        rt::spawn(async move {
                            match client.probe_workspace_paths(scope, paths.clone()).await {
                                Ok(response) => api.publish_path_probes(scope, paths, response.results, rt::time::now()),
                                Err(error) => {
                                    api.fail_path_probes(scope, &paths, rt::time::now());
                                    tracing::warn!(target: "backend", %error, "conversation path probe failed");
                                }
                            }
                        });
                    }
                }
                if let Some(desired) = api.take_gallery_subscription_change() {
                    gallery_event_followers.retain(|scope, follower| {
                        let keep = desired.get(scope) == Some(&follower.generation);
                        if !keep {
                            follower.handle.abort();
                        }
                        keep
                    });
                    for (scope, generation) in desired {
                        gallery_event_followers.entry(scope).or_insert_with(|| {
                            GalleryEventFollower {
                                generation,
                                handle: follow_gallery_repo_events(
                                    client.clone(),
                                    api.clone(),
                                    scope,
                                    generation,
                                ),
                            }
                        });
                    }
                }
                if let Some(desired) = api.take_cbase_subscription_change() {
                    cbase_event_followers.retain(|project_id, follower| {
                        let keep = desired.contains(project_id);
                        if !keep {
                            follower.handle.abort();
                        }
                        keep
                    });
                    for project_id in desired {
                        cbase_event_followers.entry(project_id).or_insert_with(|| {
                            CbaseEventFollower {
                                handle: follow_cbase_repo_events(
                                    client.clone(),
                                    api.clone(),
                                    project_id,
                                ),
                            }
                        });
                    }
                }
                let desired_attached = api.attached_workspace_subscriptions();
                attached_workspace_followers.retain(|key, follower| {
                    let keep = desired_attached.contains(key);
                    if !keep { follower.abort(); }
                    keep
                });
                for (scope, root) in desired_attached {
                    attached_workspace_followers.entry((scope, root.clone())).or_insert_with(||
                        super::repo_followers::follow_attached_workspace_events(client.clone(), api.clone(), scope, root));
                }
                if let Some(desired) = api.take_workspace_tree_subscription_change() {
                    if let Some(follower) = workspace_tree_follower.take() { follower.abort(); }
                    workspace_tree_follower = desired.map(|scope|
                        super::repo_followers::follow_workspace_tree_events(client.clone(), api.clone(), scope));
                }
                if let Some(desired) = api.take_open_document_subscription_change() {
                    open_document_followers.retain(|scope, follower| {
                        let keep = desired.contains(scope);
                        if !keep {
                            follower.abort();
                        }
                        keep
                    });
                    for scope in desired {
                        open_document_followers.entry(scope).or_insert_with(|| {
                            follow_open_document_repo_events(client.clone(), api.clone(), scope)
                        });
                    }
                }
                if let Some(desired) = api.take_cdp_browser_desired_change() {
                    cdp_browser_followers.retain(|tab_id, follower| {
                        let keep = desired.get(tab_id) == Some(&follower.spec);
                        if !keep {
                            follower.handle.abort();
                        }
                        keep
                    });
                    for (tab_id, spec) in desired {
                        cdp_browser_followers.entry(tab_id).or_insert_with(|| {
                            follow_cdp_browser(client.clone(), api.clone(), tab_id, spec)
                        });
                    }
                }
                for command in api.drain_cdp_browser_commands() {
                    if let Some(follower) = cdp_browser_followers.get(&command.tab_id) {
                        if follower.commands.send(command.command).is_err() {
                            tracing::warn!(target: "browser", tab_id = %command.tab_id, "CDP browser command channel closed");
                        }
                    }
                }
                if let Some(desired) = api.take_review_subscription_change() {
                    desired_review_scope = desired;
                    let release_at = rt::time::now().saturating_add(Duration::from_secs(5));
                    for (scope, follower) in &mut review_followers {
                        follower.release_at = if Some(*scope) == desired {
                            None
                        } else {
                            Some(release_at)
                        };
                    }
                    if let Some(scope) = desired {
                        let should_open = review_followers
                            .get(&scope)
                            .is_none_or(|follower| follower.handle.is_finished());
                        if should_open {
                            review_followers.insert(
                                scope,
                                ReviewEventFollower {
                                    handle: follow_review_repo_events(
                                        client.clone(),
                                        api.clone(),
                                        scope,
                                    ),
                                    release_at: None,
                                },
                            );
                        }
                    }
                }
                let now = rt::time::now();
                review_followers.retain(|_, follower| {
                    let expired = follower
                        .release_at
                        .is_some_and(|deadline| deadline <= now);
                    if expired {
                        follower.handle.abort();
                    }
                    !expired
                });
                if let Some(scope) = desired_review_scope {
                    if let Some(follower) = review_followers.get_mut(&scope) {
                        follower.release_at = None;
                    }
                }

                if let Some(desired) = api.take_run_diff_subscription_change() {
                    desired_run_diff = desired;
                    let release_at = rt::time::now().saturating_add(Duration::from_secs(5));
                    for (run_id, follower) in &mut run_diff_followers {
                        follower.release_at = if Some(*run_id) == desired {
                            None
                        } else {
                            Some(release_at)
                        };
                    }
                    if let Some(run_id) = desired {
                        let should_open = run_diff_followers
                            .get(&run_id)
                            .is_none_or(|follower| follower.handle.is_finished());
                        if should_open {
                            api.publish_run_diff_loading(run_id);
                            run_diff_followers.insert(
                                run_id,
                                ReviewEventFollower {
                                    handle: follow_run_diff_stream(
                                        client.clone(),
                                        api.clone(),
                                        run_id,
                                    ),
                                    release_at: None,
                                },
                            );
                        }
                    }
                }
                let now = rt::time::now();
                run_diff_followers.retain(|_, follower| {
                    let expired = follower
                        .release_at
                        .is_some_and(|deadline| deadline <= now);
                    if expired {
                        follower.handle.abort();
                    }
                    !expired
                });
                if let Some(run_id) = desired_run_diff {
                    if let Some(follower) = run_diff_followers.get_mut(&run_id) {
                        follower.release_at = None;
                    }
                }

                let wanted_panel = api.panel_diff_scope();
                if panel_diff_follower.as_ref().map(|(key,_)| *key) != wanted_panel {
                    if let Some((_,handle)) = panel_diff_follower.take() { handle.abort(); }
                    if let Some((run,scope)) = wanted_panel {
                        panel_diff_follower=Some(((run,scope),super::card_stats::follow_panel(client.clone(),api.clone(),run,scope)));
                    }
                }
                let card_runs=api.card_stats_runs();
                card_stats_followers.retain(|run,handle| {if card_runs.contains(run) && !handle.is_finished(){true}else{handle.abort();false}});
                for run in card_runs {card_stats_followers.entry(run).or_insert_with(||super::card_stats::follow(client.clone(),api.clone(),run));}
                api.flush_task_icons(&client).await;
                drain_workspace_requests(&client, &host, &api).await;
                drain_integration_requests(&client, &host, &api, &gallery_video_thumbnail_slots).await;
                super::cloud::drain(&client, &api);
                super::remote_hosts::drain(&client, &api);
                drain_review_requests(&client, &api).await;
                for task_id in api.drain_open_tasks() {
                    ensure_task_follower(
                        &mut followers,
                        task_id,
                        client.clone(),
                        api.clone(),
                    );
                }
                let checks = api.drain_session_checks();
                for asked in checks.chunks(SESSION_CHECK_BATCH) {
                    let asked = asked.to_vec();
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let query = server_contract::SessionListQuery {
                            archived: true,
                            ids: Some(
                                asked
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(","),
                            ),
                            limit: asked.len(),
                            ..Default::default()
                        };
                        let archived = client
                            .session_list(&query)
                            .await
                            .map(|page| page.sessions.into_iter().map(|s| s.id).collect())
                            .map_err(|error| error.to_string());
                        api.publish_session_check(super::SessionCheck { asked, archived });
                    });
                }
                for run_id in api.drain_run_lookups() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        match client.get_task_run_with_task(run_id).await {
                            Ok(response) => api.publish_run_lookup(response),
                            Err(error) => tracing::warn!(
                                target: "backend",
                                %run_id,
                                %error,
                                "deep-link run lookup failed"
                            ),
                        }
                    });
                }
                for task_id in api.drain_task_reference_refreshes() {
                    rt::spawn(load_task_references(
                        client.clone(),
                        api.clone(),
                        task_id,
                    ));
                }
                for task_id in api.conversation_history_load_requests() {
                    for run in api.reserve_conversation_history(task_id) {
                        rt::spawn(replay_historic_run_logs(
                            client.clone(),
                            api.clone(),
                            task_id,
                            run.id,
                            run.created_at,
                        ));
                    }
                }

                for key in api.drain_task_previews() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let exchange = match client.task_last_message(key.task_id).await {
                            Ok(exchange) => exchange,
                            Err(error) => {
                                tracing::warn!(target: "backend", task = %key.task_id, %error, "task preview load failed");
                                api.publish_task_preview(key, Err(()));
                                return;
                            }
                        };
                        let turns = match client.task_exchange_turns(key.task_id).await {
                            Ok(response) => response.turns,
                            Err(error) => {
                                tracing::warn!(target: "backend", task = %key.task_id, %error, "task preview turns load failed");
                                api.publish_task_preview(key, Err(()));
                                return;
                            }
                        };
                        let pending_question = if key.awaiting_input {
                            match client.task_pending_question(key.task_id).await {
                                Ok(response) => extract_pending_question(&response),
                                Err(error) => {
                                    tracing::warn!(target: "backend", task = %key.task_id, %error, "pending question preview load failed");
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        api.publish_task_preview(
                            key,
                            Ok(TaskPreviewContent {
                                exchange,
                                turns,
                                pending_question,
                            }),
                        );
                    });
                }

                for (task_id, session_id) in api.drain_task_session_previews() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        match client.task_session_exchange(task_id, session_id).await {
                            Ok(exchange) => {
                                api.publish_task_session_preview(task_id, session_id, Ok(exchange));
                            }
                            Err(error) => {
                                tracing::warn!(target: "backend", task = %task_id, %session_id, %error, "task session preview load failed");
                                api.publish_task_session_preview(task_id, session_id, Err(()));
                            }
                        }
                    });
                }

                for path in api.drain_project_paths() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = client
                            .ensure_project(path.clone())
                            .await
                            .map_err(|error| error.to_string());
                        api.publish_project_open(ProjectOpenResult { path, result });
                    });
                }

                if api.drain_general_chat_request() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = client
                            .ensure_general_project()
                            .await
                            .map_err(|error| error.to_string());
                        api.publish_general_chat(result);
                    });
                }

                for fork in api.drain_task_forks() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = match fork.source_run_id {
                            Some(run_id) => client.fork_task_run(run_id, fork.workspace).await,
                            None => {
                                client
                                    .fork_task_latest(fork.source_task_id, fork.workspace)
                                    .await
                            }
                        }
                        .map_err(|error| {
                            tracing::warn!(target: "backend", task = %fork.source_task_id, error = %format!("{error:#}"), "fork task failed");
                            crate::services::backend::session_response_detail(&error)
                                .unwrap_or_default()
                                .to_owned()
                        });
                        api.publish_task_fork_result(TaskForkResult {
                            source_task_id: fork.source_task_id,
                            result,
                        });
                    });
                }

                for change in api.drain_task_status_changes() {
                    if let Some(follower) = followers.remove(&change.task_id) {
                        follower.abort();
                    }
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        if change.cancel_active_first {
                            // No active run is a harmless 404; archiving must
                            // continue even when cancellation has nothing to do.
                            let _ = client.cancel_task(change.task_id).await;
                        }
                        match client
                            .update_task_status(change.task_id, change.status)
                            .await
                        {
                            Ok(task) => api.publish_task_record(task),
                            Err(error) => tracing::warn!(
                                target: "backend",
                                task = %change.task_id,
                                %error,
                                "task status update failed"
                            ),
                        }
                    });
                }

                for (task_id, requested_title) in api.drain_task_title_changes() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = client
                            .update_task_title(task_id, requested_title.clone())
                            .await
                            .map_err(|error| {
                                tracing::warn!(target: "backend", task = %task_id, error = %format!("{error:#}"), "failed to save session title");
                                crate::services::backend::session_response_detail(&error)
                                    .unwrap_or_default()
                                    .to_owned()
                            });
                        api.publish_task_title_result(TaskTitleResult {
                            task_id,
                            requested_title,
                            result,
                        });
                    });
                }

                for pending in api.drain_approval_responses() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = client
                            .respond_approval(&pending.approval_id, &pending.response)
                            .await
                            .map(|response| response.status)
                            .map_err(|error| error.to_string());
                        api.publish_approval_response_result(ApprovalResponseResult {
                            tab_id: pending.tab_id,
                            task_id: pending.task_id,
                            approval_id: pending.approval_id,
                            result,
                        });
                    });
                }

                for (task_id, item_id) in api.drain_queue_withdrawals() {
                    let client = client.clone();
                    rt::spawn(async move {
                        // Already started or withdrawn elsewhere; the stream
                        // shows the truth.
                        if let Err(error) = client.withdraw_queued_message(task_id, item_id).await {
                            tracing::debug!(target: "backend", %task_id, %item_id, %error, "queued message not withdrawn");
                        }
                    });
                }

                for command in api.drain_session_queue_commands() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = apply_session_queue_command(&client, &command).await;
                        api.publish_session_queue_result(SessionQueueCommandResult {
                            id: command.id,
                            error: result.err().map(|error| error.to_string()),
                        });
                    });
                }

                for cancel in api.drain_prompt_cancels() {
                    let client = client.clone();
                    let api = api.clone();
                    rt::spawn(async move {
                        let result = if let Some(run_id) = cancel.run_id {
                            client.cancel_task_run(run_id).await
                        } else if let Some(task_id) = cancel.task_id {
                            client.cancel_task(task_id).await
                        } else {
                            Ok(())
                        };
                        let status = match result {
                            Ok(()) => PromptDispatchStatus::Cancelled {
                                task_id: cancel.task_id,
                                run_id: cancel.run_id,
                            },
                            Err(error) => PromptDispatchStatus::CancelFailed {
                                task_id: cancel.task_id,
                                run_id: cancel.run_id,
                                error: error.to_string(),
                            },
                        };
                        api.publish_prompt_dispatch(PromptDispatchResult {
                            origin_tab: cancel.origin_tab,
                            status,
                        });
                        api.clear_resolved_prompt_run(Some(cancel.origin_tab));
                    });
                }

                // Composer submissions: a follow-up when a session is open,
                // otherwise a new task.
                for queued in api.drain_prompts() {
                    let QueuedPrompt {
                        origin_tab,
                        task_id,
                        project_id,
                        project_path,
                        title: _,
                        prompt,
                        context_refs,
                        selected_skill_ids,
                        image_ids,
                        mode,
                        executor_profile_id,
                        use_worktree,
                        target_branch,
                        execution_location,
                    } = queued;
                    // A first turn must be recorded even when Stop was clicked
                    // before this queue drained. Creation consumes that intent
                    // only after its response identifies the run to cancel.
                    // Follow-ups handle pre-send cancellation in run_prompt.
                    match task_id {
                        Some(task_id) => {
                            ensure_task_follower(
                                &mut followers,
                                task_id,
                                client.clone(),
                                api.clone(),
                            );
                            let _submission = run_prompt(
                                client.clone(),
                                api.clone(),
                                origin_tab,
                                task_id,
                                RunPromptRequest {
                                    prompt,
                                    context_refs,
                                    selected_skill_ids,
                                    image_ids,
                                    mode,
                                    executor_profile_id,
                                    use_worktree,
                                    target_branch,
                                    execution_location,
                                },
                            );
                        }
                        None => {
                            let project_id = match (project_id, project_path) {
                                (Some(project_id), _) => project_id,
                                (None, Some(path)) => match client.ensure_project(path).await {
                                    Ok(project) => {
                                        let project_id = project.id;
                                        if let Some(existing) = projects
                                            .iter_mut()
                                            .find(|existing| existing.id == project_id)
                                        {
                                            *existing = project;
                                        } else {
                                            projects.push(project);
                                        }
                                        api.publish_projects(projects.clone());
                                        navigation.invalidate();
                                        project_id
                                    }
                                    Err(error) => {
                                        tracing::warn!(target: "backend", %error, "failed to ensure prompt project");
                                        publish_prompt_failed(&api, origin_tab, error.to_string());
                                        continue;
                                    }
                                },
                                (None, None) => {
                                    match target_project(&client, &mut projects).await {
                                        Some(project_id) => {
                                            api.publish_projects(projects.clone());
                                            navigation.invalidate();
                                            project_id
                                        }
                                        None => {
                                            tracing::warn!(target: "backend", "no project to create task in; prompt dropped");
                                            publish_prompt_failed(
                                                &api,
                                                origin_tab,
                                                "No project is available for this prompt".into(),
                                            );
                                            continue;
                                        }
                                    }
                                }
                            };
                            let Some(workspace_path) = projects.iter().find(|project| project.id == project_id).map(|project| project.git_repo_path.clone()) else {
                                publish_prompt_failed(&api, origin_tab, "Project workspace is unavailable".into());
                                continue;
                            };
                            let _submission = create_prompt(client.clone(), api.clone(), origin_tab, workspace_path, RunPromptRequest {
                                prompt, context_refs, selected_skill_ids, image_ids, mode,
                                executor_profile_id, use_worktree, target_branch, execution_location,
                            });
                        }
                    }
                }
            }
        }
        // The existing 200 ms drain still bounds label latency. Rebuild only
        // when an input or the actual next label value changes, not on every
        // unrelated persistence/command event.
        let now = rt::time::utc_now();
        if navigation.due(now) {
            api.publish_nav(backend_protocol::build_nav(&projects, &tasks, now));
            navigation.projected(now, tasks.iter().map(|task| task.updated_at));
        }
    }
}

async fn flush_pending_ui_state(client: &Backend, api: &SharedApiState) {
    let patch = api.drain_ui_writes();
    if !patch.is_empty() {
        match client.update_ui_state_envelope(&patch).await {
            Ok(ui_state) => api.publish_ui_state_envelope(ui_state),
            Err(err) => {
                tracing::warn!(target: "backend", %err, "ui-state update failed; retrying coalesced draft writes");
                api.requeue_ui_writes(patch);
            }
        }
    }
    api.ui_state_flushed();
}
