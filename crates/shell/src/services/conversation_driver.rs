use std::collections::{HashMap, HashSet};

use super::backend::Backend;
use super::feeds::KeyedFeedEvent;
use backend_protocol::{ProjectId, RunId, SendTaskMessageRequest, StreamEvent, TaskId};
use futures::FutureExt as _;
use uuid::Uuid;

use super::{
    rt, ConversationStreamState, PromptDispatchResult, PromptDispatchStatus, RunPromptRequest,
    SessionQueueAction, SessionQueueCommand, SharedApiState, TaskDraftsState, TaskPromotion,
    TaskReferenceLists, TaskReferencesState, HISTORIC_RUN_IDLE_TIMEOUT,
};

// Commit live transcript changes at a fixed cadence. Provider patches can arrive much
// faster than a display can present them; keeping only the newest document in
// each window avoids reparsing and reshaping the full Markdown answer for
// every token while lifecycle and non-conversation UI updates remain immediate.
const LIVE_CONVERSATION_COMMIT_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(120);

pub(super) fn extract_pending_question(
    response: &backend_protocol::TaskPendingQuestionResponse,
) -> Option<String> {
    let approval = response.approval.as_ref()?;
    if approval.tool_name != "AskUserQuestion" {
        return None;
    }
    approval
        .tool_input
        .get("questions")?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("question")?.as_str())
        .map(str::trim)
        .find(|question| !question.is_empty())
        .map(str::to_string)
}

/// Ensure one long-lived task-runs follower. Prompt dispatches never replace
/// it: the stream remains the single run-state source across every turn.
pub(super) fn ensure_task_follower(
    followers: &mut HashMap<TaskId, rt::ScopeHandle>,
    task_id: TaskId,
    client: Backend,
    api: SharedApiState,
) {
    if followers
        .get(&task_id)
        .is_some_and(|handle| !handle.is_finished())
    {
        return;
    }
    tracing::debug!(target: "backend", task = %task_id, "following session");
    followers.insert(task_id, open_task(client, api, task_id));
}

/// Stops the followers of sessions the window no longer shows, with every
/// feed they opened, and forgets what they followed.
pub(super) fn release_task_followers(
    followers: &mut HashMap<TaskId, rt::ScopeHandle>,
    released: impl IntoIterator<Item = TaskId>,
    api: &SharedApiState,
) {
    for task_id in released {
        if let Some(follower) = followers.remove(&task_id) {
            follower.abort();
            tracing::debug!(target: "backend", task = %task_id, "released session follower");
        }
        api.forget_task(task_id);
    }
}

/// Send a prompt to a task. The long-lived task follower discovers the new run
/// and owns both authoritative status and log projection.
pub(super) fn run_prompt(
    client: Backend,
    api: SharedApiState,
    origin_tab: Option<Uuid>,
    task_id: TaskId,
    request: RunPromptRequest,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        if api.take_prompt_cancel_intent(origin_tab) {
            publish_prompt_cancelled(&api, origin_tab, Some(task_id), None);
            return;
        }
        let body = prompt_message_request(request);
        let started = match client.send_task_message(task_id, &body).await {
            Ok(started) => started,
            Err(err) => {
                tracing::warn!(target: "backend", %err, "failed to start run");
                if api.take_prompt_cancel_intent(origin_tab) {
                    publish_prompt_cancelled(&api, origin_tab, Some(task_id), None);
                } else {
                    publish_prompt_failed(
                        &api,
                        origin_tab,
                        crate::services::backend::session_response_detail(&err)
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
                return;
            }
        };
        tracing::info!(target: "backend", run = %started.task_run_id, "run started");
        api.publish_task_runs_loading(task_id);
        if api.resolve_prompt_run(origin_tab, task_id, started.task_run_id) {
            let result = client.cancel_task_run(started.task_run_id).await;
            match result {
                Ok(()) => publish_prompt_cancelled(
                    &api,
                    origin_tab,
                    Some(task_id),
                    Some(started.task_run_id),
                ),
                Err(error) => publish_prompt_cancel_failed(
                    &api,
                    origin_tab,
                    Some(task_id),
                    Some(started.task_run_id),
                    error.to_string(),
                ),
            }
            api.clear_resolved_prompt_run(origin_tab);
        } else {
            publish_prompt_accepted(&api, origin_tab, task_id, started.task_run_id);
        }
        // `ensure_task_follower` owns the one authoritative task controller.
        // Starting another controller here would duplicate every run/log
        // subscription after each follow-up.
    })
}

fn publish_prompt_accepted(
    api: &SharedApiState,
    origin_tab: Option<Uuid>,
    task_id: TaskId,
    run_id: RunId,
) {
    if let Some(origin_tab) = origin_tab {
        api.publish_prompt_dispatch(PromptDispatchResult {
            origin_tab,
            status: PromptDispatchStatus::Accepted { task_id, run_id },
        });
    }
}

pub(super) fn publish_prompt_failed(api: &SharedApiState, origin_tab: Option<Uuid>, error: String) {
    api.clear_resolved_prompt_run(origin_tab);
    if let Some(origin_tab) = origin_tab {
        api.publish_prompt_dispatch(PromptDispatchResult {
            origin_tab,
            status: PromptDispatchStatus::Failed(error),
        });
    }
}

pub(super) fn publish_prompt_cancelled(
    api: &SharedApiState,
    origin_tab: Option<Uuid>,
    task_id: Option<TaskId>,
    run_id: Option<RunId>,
) {
    api.clear_resolved_prompt_run(origin_tab);
    if let Some(origin_tab) = origin_tab {
        api.publish_prompt_dispatch(PromptDispatchResult {
            origin_tab,
            status: PromptDispatchStatus::Cancelled { task_id, run_id },
        });
    }
}

fn publish_prompt_cancel_failed(
    api: &SharedApiState,
    origin_tab: Option<Uuid>,
    task_id: Option<TaskId>,
    run_id: Option<RunId>,
    error: String,
) {
    if let Some(origin_tab) = origin_tab {
        api.publish_prompt_dispatch(PromptDispatchResult {
            origin_tab,
            status: PromptDispatchStatus::CancelFailed {
                task_id,
                run_id,
                error,
            },
        });
    }
}

pub(super) async fn apply_session_queue_command(
    client: &Backend,
    command: &SessionQueueCommand,
) -> anyhow::Result<()> {
    let task_id = command.task_id;
    match &command.action {
        SessionQueueAction::Queue(prompt) => {
            let body = prompt_message_request(RunPromptRequest {
                prompt: prompt.prompt.clone(),
                context_refs: prompt.context_refs.clone(),
                selected_skill_ids: prompt.selected_skill_ids.clone(),
                image_ids: prompt.image_ids.clone(),
                mode: prompt.mode.clone(),
                executor_profile_id: prompt.executor_profile_id.clone(),
                use_worktree: prompt.use_worktree,
                target_branch: prompt.target_branch.clone(),
                execution_location: prompt.execution_location,
            });
            client.queue_task_message(task_id, &body).await.map(|_| ())
        }
        SessionQueueAction::Edit { item_id, prompt } => {
            client.edit_queued_message(task_id, *item_id, prompt).await
        }
        SessionQueueAction::Reorder { item_ids } => {
            client.reorder_session_queue(task_id, item_ids).await
        }
        SessionQueueAction::SendNow { item_id } => client
            .send_queued_message_now(task_id, *item_id)
            .await
            .map(|_| ()),
    }
}

pub(super) fn create_prompt(
    client: Backend,
    api: SharedApiState,
    origin_tab: Option<Uuid>,
    create_task_id: Option<TaskId>,
    workspace_path: String,
    request: RunPromptRequest,
) -> rt::JoinHandle<()> {
    rt::spawn(async move {
        let body = new_session_request(workspace_path, create_task_id, request);
        let started = match client.start_execution_session(&body).await {
            Ok(started) => started,
            Err(error) => {
                tracing::warn!(target: "backend", error = %format!("{error:#}"), "failed to create session");
                publish_prompt_failed(
                    &api,
                    origin_tab,
                    crate::services::backend::session_response_detail(&error)
                        .unwrap_or_default()
                        .to_owned(),
                );
                return;
            }
        };
        // The execution response records a prompt and run together. Stop in
        // this window cancels that run and retains the session's first turn.
        let cancelled = api.resolve_prompt_run(origin_tab, started.task_id, started.task_run_id);
        api.select_task(started.task_id);
        if cancelled {
            match client.cancel_task_run(started.task_run_id).await {
                Ok(()) => publish_prompt_cancelled(
                    &api,
                    origin_tab,
                    Some(started.task_id),
                    Some(started.task_run_id),
                ),
                Err(error) => publish_prompt_cancel_failed(
                    &api,
                    origin_tab,
                    Some(started.task_id),
                    Some(started.task_run_id),
                    error.to_string(),
                ),
            }
            api.clear_resolved_prompt_run(origin_tab);
        } else {
            publish_prompt_accepted(&api, origin_tab, started.task_id, started.task_run_id);
        }
        if let Ok(response) = client.get_task_run_with_task(started.task_run_id).await {
            if let Some(origin_tab) = origin_tab {
                api.publish_task_promotion(TaskPromotion {
                    origin_tab,
                    task: response.task.clone(),
                });
            }
            api.publish_run_lookup(response);
        }
    })
}

pub(super) fn new_session_request(
    workspace_path: String,
    create_task_id: Option<TaskId>,
    request: RunPromptRequest,
) -> backend_protocol::StartExecutionSessionRequest {
    backend_protocol::StartExecutionSessionRequest {
        execution_location: request
            .execution_location
            .map(|location| location.to_string()),
        prompt: request.prompt,
        workspace_path,
        resume_session_id: None,
        force_new_attempt: Some(request.mode == backend_protocol::TaskMessageMode::New),
        task_id: None,
        create_task_id,
        executor_profile_id: request.executor_profile_id,
        image_ids: request.image_ids,
        use_worktree: request.use_worktree,
        target_branch: request.target_branch,
        selected_skill_ids: request.selected_skill_ids,
        context_refs: request.context_refs,
    }
}

pub(super) fn prompt_message_request(request: RunPromptRequest) -> SendTaskMessageRequest {
    let RunPromptRequest {
        prompt,
        context_refs,
        selected_skill_ids,
        image_ids,
        mode,
        executor_profile_id,
        use_worktree,
        target_branch,
        execution_location,
    } = request;
    let mut body = SendTaskMessageRequest::auto(prompt);
    body.execution_location = execution_location.map(|location| location.to_string());
    body.mode = mode;
    body.context_refs = context_refs;
    body.selected_skill_ids = selected_skill_ids;
    body.image_ids = image_ids;
    body.executor_profile_id = executor_profile_id
        .map(serde_json::to_value)
        .transpose()
        .expect("executor profile is always JSON serializable");
    body.use_worktree = use_worktree;
    body.target_branch = target_branch;
    body
}

pub(super) async fn load_task_references(client: Backend, api: SharedApiState, task_id: TaskId) {
    api.publish_task_references_loading(task_id);
    let (outgoing_result, incoming_result) = futures::join!(
        client.task_context_refs(task_id),
        client.task_referenced_by(task_id),
    );
    match outgoing_result {
        Ok(outgoing) => {
            for reference in outgoing
                .refs
                .iter()
                .filter(|reference| reference.kind == "fork")
            {
                let Some(source_task_id) = reference.target_task_id else {
                    continue;
                };
                api.select_task(source_task_id);
                if reference.mode == "native" {
                    let anchor = reference
                        .metadata_json
                        .as_deref()
                        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                        .and_then(|metadata| metadata.get("run_id")?.as_str()?.parse().ok());
                    api.request_fork_history(source_task_id, anchor);
                }
                let preview_client = client.clone();
                let preview_api = api.clone();
                rt::spawn(async move {
                    match preview_client.task_last_message(source_task_id).await {
                        Ok(message) => {
                            preview_api.publish_task_last_message(source_task_id, message)
                        }
                        Err(error) => tracing::warn!(
                            target: "backend",
                            task = %source_task_id,
                            %error,
                            "fork source last message unavailable"
                        ),
                    }
                });
            }
            api.publish_task_context_refs(task_id, outgoing.refs.clone());
            match incoming_result {
                Ok(incoming) => api.publish_task_references(
                    task_id,
                    TaskReferencesState::Ready(TaskReferenceLists {
                        outgoing: outgoing.refs,
                        incoming: incoming.refs,
                    }),
                ),
                Err(error) => {
                    tracing::warn!(target: "backend", task = %task_id, %error, "task referenced-by unavailable");
                    api.publish_task_references_failed(task_id, error.to_string());
                }
            }
        }
        Err(error) => {
            tracing::warn!(target: "backend", task = %task_id, %error, "task context refs unavailable");
            api.publish_task_context_refs(task_id, Vec::new());
            api.publish_task_references_failed(task_id, error.to_string());
        }
    }
}

/// Keeps one draft feed per project the window reads, and no other.
pub(super) fn sync_task_draft_followers(
    live: &HashSet<ProjectId>,
    client: &Backend,
    api: &SharedApiState,
    followers: &mut HashMap<ProjectId, rt::JoinHandle<()>>,
) {
    followers.retain(|project_id, follower| {
        if live.contains(project_id) && !follower.is_finished() {
            true
        } else {
            follower.abort();
            false
        }
    });
    for &project_id in live {
        followers
            .entry(project_id)
            .or_insert_with(|| follow_task_drafts(client.clone(), api.clone(), project_id));
    }
}

fn follow_task_drafts(
    client: Backend,
    api: SharedApiState,
    project_id: ProjectId,
) -> rt::JoinHandle<()> {
    api.publish_task_drafts(project_id, TaskDraftsState::Loading);
    rt::spawn(async move {
        let mut last_good = Vec::new();
        let mut stream = client.subscribe_task_drafts(project_id);
        while let Some(event) = stream.recv().await {
            match event {
                StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                    let drafts = task_drafts_from_document(&document, project_id);
                    last_good = drafts.clone();
                    api.publish_task_drafts(project_id, TaskDraftsState::Ready(drafts));
                }
                StreamEvent::Disconnected(error) => {
                    api.publish_task_drafts(
                        project_id,
                        TaskDraftsState::Disconnected {
                            last_good: last_good.clone(),
                            error,
                        },
                    );
                }
                StreamEvent::Finished => break,
                StreamEvent::Frame(_) => {}
            }
        }
    })
}

pub(super) fn task_drafts_from_document(
    document: &backend_protocol::PatchDocument,
    project_id: ProjectId,
) -> Vec<backend_protocol::TaskDraft> {
    let mut drafts = document
        .collection_as::<backend_protocol::TaskDraftEventValue>("task_drafts")
        .into_iter()
        .filter(|event| event.project_id == project_id)
        .map(|event| event.draft)
        .collect::<Vec<_>>();
    drafts.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    drafts
}

/// Keep a task's authoritative run/session snapshots live and retain one log
/// follower per run. Completed history remains mounted while a newer run is
/// streaming, so follow-ups can never replace the earlier transcript.
/// One session's follower. Everything it spawns (the sessions and queue
/// feeds, run logs, history replays) belongs to its scope and stops with it.
fn open_task(client: Backend, api: SharedApiState, task_id: TaskId) -> rt::ScopeHandle {
    rt::spawn_scope(async move {
        api.publish_conversation_stream(task_id, ConversationStreamState::Loading);
        rt::spawn(load_task_references(client.clone(), api.clone(), task_id));
        api.publish_task_runs_loading(task_id);
        let mut runs = client.subscribe_task_runs(task_id);
        let sessions_client = client.clone();
        let sessions_api = api.clone();
        rt::spawn(async move {
            let mut sessions = sessions_client.subscribe_task_sessions(task_id);
            while let Some(event) = sessions.recv().await {
                match event {
                    KeyedFeedEvent::Changes(changes) => {
                        sessions_api.publish_task_session_changes(task_id, changes);
                    }
                    KeyedFeedEvent::Finished => break,
                    KeyedFeedEvent::Disconnected(error) => sessions_api
                        .publish_conversation_stream(
                            task_id,
                            ConversationStreamState::Reconnecting(error),
                        ),
                }
            }
        });
        let queue_client = client.clone();
        let queue_api = api.clone();
        rt::spawn(async move {
            let mut queue = queue_client.subscribe_session_queue(task_id);
            while let Some(event) = queue.recv().await {
                match event {
                    StreamEvent::Snapshot(document) | StreamEvent::Update(document) => {
                        queue_api.publish_session_queue(
                            task_id,
                            document.collection_as("session_queue"),
                        );
                    }
                    StreamEvent::Finished => break,
                    StreamEvent::Disconnected(_) | StreamEvent::Frame(_) => {}
                }
            }
        });
        let mut log_followers: HashMap<RunId, rt::JoinHandle<()>> = HashMap::new();
        loop {
            match runs.recv().await {
                Some(KeyedFeedEvent::Changes(changes)) => {
                    api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
                    api.publish_task_run_changes(task_id, changes);
                }
                Some(KeyedFeedEvent::Finished) | None => {
                    api.publish_conversation_stream(
                        task_id,
                        ConversationStreamState::Reconnecting("Task run feed ended".into()),
                    );
                    rt::time::sleep(std::time::Duration::from_millis(500)).await;
                    runs = client.subscribe_task_runs(task_id);
                    continue;
                }
                Some(KeyedFeedEvent::Disconnected(error)) => {
                    api.publish_conversation_stream(
                        task_id,
                        ConversationStreamState::Reconnecting(error),
                    );
                    continue;
                }
            }
            let window = api.task_run_window(task_id);
            let list = window.rows();
            log_followers.retain(|run_id, follower| {
                !follower.is_finished()
                    || list.iter().any(|run| {
                        run.id == *run_id
                            && matches!(
                                run.status,
                                backend_protocol::RunStatus::Pending
                                    | backend_protocol::RunStatus::Running
                            )
                    })
            });
            for run in list.iter().filter(|run| {
                matches!(
                    run.status,
                    backend_protocol::RunStatus::Pending | backend_protocol::RunStatus::Running
                )
            }) {
                log_followers.entry(run.id).or_insert_with(|| {
                    rt::spawn(follow_run_logs(
                        client.clone(),
                        api.clone(),
                        task_id,
                        run.id,
                        run.created_at,
                    ))
                });
            }
            if let Some(run) = list
                .iter()
                .filter(|run| {
                    matches!(
                        run.status,
                        backend_protocol::RunStatus::Pending | backend_protocol::RunStatus::Running
                    )
                })
                .max_by_key(|run| run.created_at)
            {
                if log_followers
                    .get(&run.id)
                    .is_some_and(|follower| !follower.is_finished())
                {
                    api.publish_streaming_run(task_id, run.id);
                }
            }
            for run in api.reserve_conversation_history(task_id) {
                rt::spawn(replay_historic_run_logs(
                    client.clone(),
                    api.clone(),
                    task_id,
                    run.id,
                    run.created_at,
                ));
            }
            if let Some(profile) = backend_protocol::latest_run(list)
                .and_then(|run| run.executor_label.as_deref())
                .and_then(|value| serde_json::from_str(value).ok())
            {
                api.publish_task_executor_profile(task_id, profile);
            }
        }
    })
}

/// Subscribe to one run's log stream and publish its conversation on every
/// change. The stream reconnects internally, and a reconnect replays history,
/// so republishing the whole projection each time is correct.
async fn follow_run_logs(
    client: Backend,
    api: SharedApiState,
    task_id: TaskId,
    run_id: RunId,
    created_at: chrono::DateTime<chrono::Utc>,
) {
    loop {
        let stream = client.subscribe_run_logs(run_id);
        if consume_run_log_stream(stream, api.clone(), task_id, run_id, created_at).await {
            break;
        }
        rt::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    if api.reserve_final_history_replay(run_id) {
        rt::spawn(replay_historic_run_logs(
            client, api, task_id, run_id, created_at,
        ));
    }
}

pub(super) async fn consume_run_log_stream(
    mut stream: rt::sync::mpsc::UnboundedReceiver<StreamEvent>,
    api: SharedApiState,
    task_id: TaskId,
    run_id: RunId,
    created_at: chrono::DateTime<chrono::Utc>,
) -> bool {
    enum Wake {
        Event(Option<StreamEvent>),
        Commit,
    }

    let mut pending_document = None;
    let mut commit_deadline = None;
    loop {
        let wake = if let Some(deadline) = commit_deadline {
            futures::select! {
                event = stream.recv().fuse() => Wake::Event(event),
                () = rt::time::sleep_until(deadline) => Wake::Commit,
            }
        } else {
            Wake::Event(stream.recv().await)
        };
        match wake {
            Wake::Commit => {
                if let Some(document) = pending_document.take() {
                    publish_run_log_document(&api, task_id, run_id, created_at, document);
                }
                commit_deadline = None;
            }
            Wake::Event(Some(StreamEvent::Snapshot(doc) | StreamEvent::Update(doc))) => {
                api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
                pending_document = Some(doc);
                commit_deadline.get_or_insert_with(|| {
                    rt::time::now().saturating_add(LIVE_CONVERSATION_COMMIT_INTERVAL)
                });
            }
            Wake::Event(Some(StreamEvent::Finished)) => {
                if let Some(document) = pending_document.take() {
                    publish_run_log_document(&api, task_id, run_id, created_at, document);
                }
                api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
                tracing::info!(target: "backend", run = %run_id, "run finished");
                api.finish_streaming_run(task_id, run_id);
                return true;
            }
            Wake::Event(Some(StreamEvent::Disconnected(error))) => {
                if let Some(document) = pending_document.take() {
                    publish_run_log_document(&api, task_id, run_id, created_at, document);
                }
                api.publish_conversation_stream(
                    task_id,
                    ConversationStreamState::Reconnecting(error),
                );
                commit_deadline = None;
            }
            Wake::Event(Some(StreamEvent::Frame(_))) => {}
            Wake::Event(None) => {
                if let Some(document) = pending_document.take() {
                    publish_run_log_document(&api, task_id, run_id, created_at, document);
                }
                api.publish_conversation_stream(
                    task_id,
                    ConversationStreamState::Reconnecting(
                        "Run stream ended before completion".into(),
                    ),
                );
                return false;
            }
        }
    }
}

fn publish_run_log_document(
    api: &SharedApiState,
    task_id: TaskId,
    run_id: RunId,
    created_at: chrono::DateTime<chrono::Utc>,
    document: backend_protocol::PatchDocument,
) {
    let values = document.collection("entries");
    let entries = backend_protocol::display_entries_from_log_document(run_id, &values);
    api.publish_run_conversation(task_id, run_id, created_at, entries);
    api.publish_run_approvals(task_id, run_id, document.collection_as("approvals"));
}

/// Replay one completed run authoritatively. Every received frame re-arms the
/// idle deadline; incomplete attempts retry with bounded backoff and are never
/// committed as true history.
pub(super) async fn replay_historic_run_logs(
    client: Backend,
    api: SharedApiState,
    task_id: TaskId,
    run_id: RunId,
    created_at: chrono::DateTime<chrono::Utc>,
) {
    const RETRY_BACKOFF: [std::time::Duration; 2] = [
        std::time::Duration::from_secs(1),
        std::time::Duration::from_secs(3),
    ];

    for attempt in 0..=RETRY_BACKOFF.len() {
        let stream = client.subscribe_run_logs(run_id);
        let replay = consume_historic_run_stream(stream, HISTORIC_RUN_IDLE_TIMEOUT, |document| {
            if api.is_fork_history_source(task_id) {
                publish_run_log_document(&api, task_id, run_id, created_at, document.clone());
            }
        })
        .await;
        if let Err(error) = &replay {
            tracing::warn!(target: "backend", run = %run_id, attempt, %error, "historic run replay incomplete");
        }
        if let Ok(latest) = replay {
            let entries = latest
                .as_ref()
                .map(|document| {
                    backend_protocol::display_entries_from_log_document(
                        run_id,
                        &document.collection("entries"),
                    )
                })
                .unwrap_or_default();
            let approvals = latest
                .as_ref()
                .map(|document| document.collection_as("approvals"))
                .unwrap_or_default();
            api.publish_historic_run_conversation(task_id, run_id, created_at, entries);
            api.publish_run_approvals(task_id, run_id, approvals);
            api.publish_conversation_stream(task_id, ConversationStreamState::Ready);
            return;
        }

        if let Some(delay) = RETRY_BACKOFF.get(attempt) {
            rt::time::sleep(*delay).await;
        }
    }

    // Never bless a partial/failed replay as authoritative. Releasing the
    // reservation keeps the run retryable from the history affordance.
    api.fail_conversation_history_run(run_id);
    api.publish_conversation_stream(task_id, ConversationStreamState::HistoryLoadFailed);
}

pub(super) async fn consume_historic_run_stream(
    mut stream: rt::sync::mpsc::UnboundedReceiver<StreamEvent>,
    idle_timeout: std::time::Duration,
    mut on_partial: impl FnMut(&backend_protocol::PatchDocument),
) -> Result<Option<backend_protocol::PatchDocument>, String> {
    let mut latest = None;
    loop {
        match rt::time::timeout(idle_timeout, stream.recv()).await {
            Ok(Some(StreamEvent::Snapshot(document) | StreamEvent::Update(document))) => {
                on_partial(&document);
                latest = Some(document);
            }
            Ok(Some(StreamEvent::Finished)) => return Ok(latest),
            Ok(Some(StreamEvent::Disconnected(error))) => return Err(error),
            Ok(Some(StreamEvent::Frame(_))) => {}
            Ok(None) => return Err("Replay stream ended before completion".into()),
            Err(_) => return Err("Replay idle timeout".into()),
        }
    }
}

/// Pick the project a composer-created task with no destination lands in:
/// the current General project. When the list does not name one yet, the
/// backend ensures it, so the chat never lands in a stale chats root of an
/// older build or in an unrelated repository.
pub(super) async fn target_project(
    client: &Backend,
    projects: &mut Vec<backend_protocol::Project>,
) -> Option<ProjectId> {
    if let Some(id) = crate::open_projects::current_general(projects) {
        return Some(id);
    }
    match client.ensure_general_project().await {
        Ok(general) => {
            let id = general.id;
            projects.push(general);
            Some(id)
        }
        Err(err) => {
            tracing::warn!(target: "backend", %err, "failed to ensure general project");
            None
        }
    }
}
