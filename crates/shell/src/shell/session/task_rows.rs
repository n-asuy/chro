use std::collections::{HashMap, HashSet};

use ::workspace::TabId;
use backend_protocol::{TaskId, TaskStatus};

use crate::hydration::HydrationState;
use crate::shell::PendingTaskOverlay;

/// Projects an in-flight prompt into the display-entry shape the backend will
/// stream back for it. The optimistic message then travels the one conversation
/// projection, instead of a parallel transcript with its own message styling.
pub(in crate::shell) fn optimistic_conversation_entry(
    tab_id: TabId,
    run_id: backend_protocol::RunId,
    content: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> backend_protocol::DisplayEntry {
    backend_protocol::DisplayEntry {
        key: format!("pending-user-{tab_id}"),
        run_id,
        source_index: usize::MAX,
        kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
            backend_protocol::NormalizedEntry {
                timestamp: Some(now.to_rfc3339()),
                entry_type: backend_protocol::NormalizedEntryType::UserMessage,
                content: content.to_string(),
                metadata: None,
            },
        ))
        .into(),
        wire: serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {"type": {"type": "user_message"}, "content": content}
        })
        .into(),
    }
}

pub(in crate::shell) fn run_has_user_message(
    entries: &[backend_protocol::DisplayEntry],
    run_id: backend_protocol::RunId,
) -> bool {
    entries
        .iter()
        .any(|entry| entry.run_id == run_id && entry.is_user_message())
}

pub(in crate::shell) fn tasks_with_ui_overlays(
    raw_tasks: &[backend_protocol::Task],
    promoted_tasks: &HashMap<TaskId, backend_protocol::Task>,
    pending_task_rows: &HashMap<TabId, PendingTaskOverlay>,
    title_overrides: &HashMap<TaskId, String>,
) -> Vec<backend_protocol::Task> {
    let mut occupied_task_ids = raw_tasks.iter().map(|task| task.id).collect::<HashSet<_>>();
    let mut tasks = raw_tasks
        .iter()
        .cloned()
        .chain(
            promoted_tasks
                .iter()
                .filter(|(task_id, _)| !occupied_task_ids.contains(task_id))
                .map(|(_, task)| task.clone()),
        )
        .collect::<Vec<_>>();
    occupied_task_ids.extend(promoted_tasks.keys().copied());
    for (tab_id, target_id) in pending_task_targets(raw_tasks, pending_task_rows) {
        let overlay = &pending_task_rows[&tab_id];
        if let Some(task) = tasks.iter_mut().find(|task| task.id == target_id) {
            // A submission the backend has already settled contributes
            // nothing. Its tab clears the overlay only while that tab's run
            // stream is loaded, so a leftover one must not keep forcing the
            // optimistic active session onto the real row.
            if pending_submission_settled_by_task(overlay, task) {
                continue;
            }
            if task.title.trim().is_empty() {
                task.title.clone_from(&overlay.task.title);
            }
            task.active_session_id = task.active_session_id.or(overlay.task.active_session_id);
            task.updated_at = task.updated_at.max(overlay.task.updated_at);
            continue;
        }
        if occupied_task_ids.insert(overlay.task.id) {
            tasks.push(overlay.task.clone());
        }
    }
    for task in &mut tasks {
        if let Some(title) = title_overrides.get(&task.id) {
            task.title.clone_from(title);
        }
    }
    tasks
}

/// The backend settled the submission once it accepted the run and the task
/// row, updated after the send, no longer names an active session.
fn pending_submission_settled_by_task(
    overlay: &PendingTaskOverlay,
    task: &backend_protocol::Task,
) -> bool {
    overlay.run_id.is_some()
        && task.active_session_id.is_none()
        && task.updated_at > overlay.submitted_at
}

pub(in crate::shell) fn pending_task_targets(
    raw_tasks: &[backend_protocol::Task],
    pending_task_rows: &HashMap<TabId, PendingTaskOverlay>,
) -> Vec<(TabId, TaskId)> {
    let mut pending = pending_task_rows.iter().collect::<Vec<_>>();
    pending.sort_by(|(tab_a, a), (tab_b, b)| {
        a.task
            .created_at
            .cmp(&b.task.created_at)
            .then_with(|| tab_a.as_uuid().cmp(&tab_b.as_uuid()))
    });
    let mut claimed_stream_tasks = HashSet::new();
    pending
        .into_iter()
        .map(|(tab_id, overlay)| {
            let target_id = if overlay.started_without_task {
                raw_tasks
                    .iter()
                    .filter(|task| {
                        task.project_id == overlay.task.project_id
                            && !overlay.known_task_ids.contains(&task.id)
                            && !claimed_stream_tasks.contains(&task.id)
                    })
                    .max_by_key(|task| task.created_at)
                    .map(|task| task.id)
                    .unwrap_or(overlay.task.id)
            } else {
                overlay.task.id
            };
            claimed_stream_tasks.insert(target_id);
            (*tab_id, target_id)
        })
        .collect()
}

pub(in crate::shell) fn optimistic_new_task_row(
    tab_id: TabId,
    project_id: backend_protocol::ProjectId,
    title: String,
    timestamp: chrono::DateTime<chrono::Utc>,
) -> backend_protocol::Task {
    backend_protocol::Task {
        id: TaskId::from_uuid(tab_id.as_uuid()),
        slug: None,
        project_id,
        parent_task_id: None,
        title,
        description: None,
        status: TaskStatus::Pending,
        due_at: None,
        branch: None,
        worktree_path: None,
        home_dir: None,
        icon: None,
        archived_at: None,
        worktree_deleted: false,
        active_session_id: Some(tab_id.as_uuid()),
        awaiting_input: false,
        created_at: timestamp,
        updated_at: timestamp,
        sort_order: 0,
        last_executor: None,
        last_summary: None,
        forked_from_title: None,
        delegated_from_title: None,
        delegated_from_id: None,
        note: None,
        merge_state: None,
        archive_reason: None,
    }
}

pub(in crate::shell) fn sort_sidebar_tasks(
    tasks: &mut [backend_protocol::Task],
    mode: crate::session_preferences::ProjectSortMode,
) {
    tasks.sort_by(|a, b| match mode {
        crate::session_preferences::ProjectSortMode::Recent => b.updated_at.cmp(&a.updated_at),
        crate::session_preferences::ProjectSortMode::NameAsc => a.title.cmp(&b.title),
        crate::session_preferences::ProjectSortMode::NameDesc => b.title.cmp(&a.title),
    });
}

pub(in crate::shell) fn infer_task_title(text: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Some(first_line) = text.lines().find(|line| !line.trim().is_empty()) else {
        return now.format("Session %Y-%m-%d %H:%M").to_string();
    };
    let first_line = first_line.trim();
    let mut utf16_units = 0;
    first_line
        .chars()
        .take_while(|character| {
            let next = utf16_units + character.len_utf16();
            if next > 80 {
                false
            } else {
                utf16_units = next;
                true
            }
        })
        .collect()
}

pub(in crate::shell) fn derive_pending_task_title(prompt: &str) -> String {
    let Some(first_line) = prompt
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|line| !line.is_empty())
    else {
        return String::new();
    };
    let utf16 = first_line.encode_utf16().collect::<Vec<_>>();
    if utf16.len() <= 80 {
        return first_line;
    }
    let mut title = String::from_utf16_lossy(&utf16[..77]);
    title.truncate(title.trim_end().len());
    title.push_str("...");
    title
}

pub(in crate::shell) fn hydration_empty_state_copy(
    state: &HydrationState,
) -> (&'static str, &'static str) {
    match state {
        HydrationState::ShellOnly => ("Starting Chro", "Preparing local services"),
        HydrationState::LoadingMetadata => ("Loading workspace", "Connecting to the local backend"),
        HydrationState::MetadataReady => ("Preparing session", "Workspace metadata is ready"),
        HydrationState::Ready => (
            "What are we building?",
            "Describe an outcome, attach context, or use / for a skill",
        ),
        HydrationState::Degraded(_) => (
            "Backend unavailable",
            "You can keep this tab open and retry after the local service recovers",
        ),
    }
}
