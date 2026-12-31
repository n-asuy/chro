//! UI- and transport-framework-independent wire contract for the Chro server.
//!
//! The route catalog inventories the current mounted server routes. Wire
//! DTOs live here so the native client, CLI, fixtures, and future server builds
//! cannot silently invent different JSON shapes.
//!
//! [`operator`] is the separate, versioned contract of the `/v1` operator API
//! that the `chro` CLI drives.

pub use log_types::DiffScope;
pub use log_types::{RUN_WINDOW_PATH, SNAPSHOT_PENDING_PATH};

mod approvals;
pub mod plugins;
pub use plugins::RuleMatch;
mod automations;
mod catalog;
mod cbase;
mod cloud_vm;
pub use cloud_vm::*;
mod config;
mod diagnostics;
mod directory_map;
mod feedback;
mod filesystem;
pub use feedback::*;
mod git;
mod images;
mod instance;
mod keyed_stream;
mod merges;
pub mod model_catalog;
pub mod operator;
mod projects;
mod rpc;
pub use rpc::*;
mod realtime;
mod remote_hosts;
mod run_window;
mod sessions_events;
mod skills;
mod stream;
mod task_runs;
mod tasks;
mod types;
mod updates;
pub use updates::*;
pub mod util;

/// Wire revision shared by the server and the web client bundle. The server
/// serves a bundle only when its `build.json` names this revision; bump it
/// whenever a change makes an older web client misread the wire.
pub const WEB_PROTOCOL: &str = "1";

pub mod paths {
    pub const APP_EVENTS: &str = "/rpc/events";
    use crate::{ProjectId, RunId, TaskId};

    pub const HEALTH: &str = "/health";
    pub const REMOTE_HOSTS: &str = "/rpc/remote-hosts";
    pub const PROJECTS: &str = "/rpc/projects";
    pub const ENSURE_PROJECT: &str = "/rpc/projects/ensure";
    pub const GENERAL_PROJECT: &str = "/rpc/projects/general";
    pub const TASKS: &str = "/rpc/tasks";
    pub const EXECUTIONS_CLAUDE: &str = "/rpc/executions/claude";
    pub const TASKS_REORDER: &str = "/rpc/tasks/reorder";
    pub const APPROVALS: &str = "/rpc/approvals";
    pub const TASK_STREAM: &str = "/streams/tasks";
    pub const TASK_DRAFT_STREAM: &str = "/streams/task-drafts";
    pub const UI_EVENTS: &str = "/rpc/events/ui";
    pub const UI_STATE: &str = "/rpc/ui-state";
    pub const SKILLS: &str = "/rpc/skills";
    pub const IMAGES_UPLOAD: &str = "/rpc/images/upload";
    pub const IMAGES_METADATA: &str = "/rpc/images/metadata";
    pub const EXECUTOR_PROFILE: &str = "/rpc/executor/profile";
    pub const EXECUTOR_INSTALL_STATUS: &str = "/rpc/executor/install-status";
    pub const EXECUTOR_MODELS: &str = "/rpc/executor/models";
    pub const EXECUTOR_PI_MODELS: &str = "/rpc/executor/pi/models";
    pub const EXECUTOR_PI_CREDENTIALS: &str = "/rpc/executor/pi/credentials";
    pub const EXECUTOR_PI_API_KEY: &str = "/rpc/executor/pi/api-key";
    pub const EXECUTOR_MCP_STATUS: &str = "/rpc/executor/mcp-status";
    pub const MCP_CONFIG: &str = "/rpc/mcp-config";
    pub const CLI_STATUS: &str = "/rpc/cli-status";
    pub const PREFERENCES: &str = "/rpc/preferences";
    pub const PREFERENCES_APPEARANCE: &str = "/rpc/preferences/appearance";
    pub const PREFERENCES_EDITOR: &str = "/rpc/preferences/editor";
    pub const PREFERENCES_NOTIFICATIONS: &str = "/rpc/preferences/notifications";
    pub const PREFERENCES_MERGE: &str = "/rpc/preferences/merge";
    pub const DEVELOPER_WORKTREE_INFO: &str = "/rpc/developer/worktree-info";
    pub const DEVELOPER_WORKTREE_SIZES: &str = "/rpc/developer/worktree-sizes";
    pub const DEVELOPER_WORKTREE_CLEANUP: &str = "/rpc/developer/worktree-cleanup";
    pub const FLAGS_REGISTRY: &str = "/rpc/flags/registry";
    pub const AUTOMATIONS: &str = "/rpc/automations";

    pub fn automation(id: crate::AutomationId) -> String {
        format!("/rpc/automations/{id}")
    }
    pub fn automation_run(id: crate::AutomationId) -> String {
        format!("/rpc/automations/{id}/run")
    }
    pub fn automation_read(id: crate::AutomationId) -> String {
        format!("/rpc/automations/{id}/read")
    }

    pub const PATH_INDEX_EVENTS: &str = "/rpc/path-index-events";

    pub fn project_tree(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/tree")
    }
    pub fn project_tree_events(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/tree-events")
    }

    pub fn project_entries(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/entries")
    }

    pub fn project(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}")
    }

    pub fn project_badge_color(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/badge-color")
    }

    pub fn project_file(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/file")
    }

    pub fn project_directory(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/directory")
    }

    pub fn project_rename(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/rename")
    }

    pub fn project_copy(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/copy")
    }

    pub fn project_cbase_query(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/cbase/query")
    }

    pub fn project_cbase_persist(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/cbase/persist")
    }

    pub fn project_cbase_set_property(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/cbase/set-property")
    }

    pub fn project_media(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/media")
    }

    pub fn project_active_run(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/active-run")
    }

    pub fn project_reveal(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/reveal-in-finder")
    }

    pub fn project_search(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/search")
    }

    pub fn project_probe_paths(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/probe-paths")
    }

    pub fn run_entries(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/entries")
    }

    pub fn run_file(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/file")
    }

    pub fn run_media(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/media")
    }

    pub fn run_reveal(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/reveal-in-finder")
    }

    pub fn run_absolute_path(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/absolute-path")
    }

    pub fn project_git_branches(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/git/branches")
    }

    pub fn project_git_init(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/git/init")
    }

    pub fn project_git(project_id: ProjectId, operation: &str) -> String {
        format!("/rpc/projects/{project_id}/git/{operation}")
    }

    pub fn run_git(run_id: RunId, operation: &str) -> String {
        format!("/rpc/task-runs/{run_id}/git/{operation}")
    }

    pub fn run_git_metadata(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/git")
    }

    pub fn task_diff(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/diff")
    }

    pub fn task_runs(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/runs")
    }

    pub fn task_transcript(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/transcript")
    }

    pub fn task_images(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/images")
    }

    pub fn task_merge(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/merge")
    }

    pub fn task_rebase(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/rebase")
    }

    pub fn task_merges(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/merges")
    }

    pub fn run_merge(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/merge")
    }

    pub fn run_rebase(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/rebase")
    }

    pub fn run_branch_status(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/branch-status")
    }

    pub fn run_branches(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/branches")
    }

    pub fn run_abort_conflicts(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/conflicts/abort")
    }

    pub fn task_messages(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/messages")
    }

    pub fn task(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}")
    }

    pub fn image(image_id: uuid::Uuid) -> String {
        format!("/rpc/images/{image_id}")
    }

    pub fn image_file(image_id: uuid::Uuid) -> String {
        format!("/rpc/images/{image_id}/file")
    }

    pub fn task_image_upload(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/images/upload")
    }

    pub fn run_image_upload(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/images/upload")
    }

    pub fn task_last_message(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/last-message")
    }

    pub fn task_exchanges(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/exchanges")
    }

    pub fn task_session_exchange(task_id: TaskId, session_id: uuid::Uuid) -> String {
        format!("/rpc/tasks/{task_id}/exchanges/{session_id}")
    }

    pub fn task_run_probe_paths(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/probe-paths")
    }

    pub fn task_probe_paths(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/probe-paths")
    }

    pub fn task_context_refs(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/context-refs")
    }

    pub fn task_referenced_by(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/referenced-by")
    }

    /// The session's references with one edge per counterpart: repeated
    /// edges of one kind to one session or path (a handoff per delivery,
    /// say) collapse to the first.
    pub fn task_context_refs_per_counterpart(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/context-refs?per=counterpart")
    }

    /// [`task_referenced_by`] with one edge per referencing session and kind.
    pub fn task_referenced_by_per_counterpart(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/referenced-by?per=counterpart")
    }

    pub fn task_pending_question(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/pending-question")
    }

    pub fn task_fork(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/fork")
    }

    pub fn task_delegate(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/delegate")
    }

    pub fn run_fork(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/fork")
    }

    pub fn run_worktree_deleted(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/worktree-deleted")
    }

    pub fn run_by_session(session_id: &str) -> String {
        format!("/rpc/task-runs/by-session/{session_id}")
    }

    pub fn task_status(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/status")
    }

    pub fn task_title(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/title")
    }

    pub fn task_cancel(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/cancel")
    }

    /// A task's run stream. With a window, the snapshot holds the newest
    /// `window` runs plus any still running, and says at
    /// [`crate::RUN_WINDOW_PATH`] whether older runs exist; without one it
    /// holds every run.
    pub fn task_runs_stream(task_id: TaskId, window: Option<usize>) -> String {
        match window {
            Some(window) => format!("/streams/tasks/{task_id}/runs?window={window}"),
            None => format!("/streams/tasks/{task_id}/runs"),
        }
    }

    pub fn task_drafts_stream(project_id: ProjectId) -> String {
        format!("{TASK_DRAFT_STREAM}?project_id={project_id}")
    }

    /// A task's session stream. With a window, the snapshot holds the
    /// sessions of the runs the same run-stream window holds.
    pub fn task_sessions_stream(task_id: TaskId, window: Option<usize>) -> String {
        match window {
            Some(window) => format!("/streams/tasks/{task_id}/sessions?window={window}"),
            None => format!("/streams/tasks/{task_id}/sessions"),
        }
    }

    /// One page of a task's turns: its runs, newest first, with the sessions
    /// that prompted them.
    pub fn task_turns(task_id: TaskId, start: crate::TurnPageStart, limit: usize) -> String {
        match start {
            crate::TurnPageStart::Newest => format!("/rpc/tasks/{task_id}/turns?limit={limit}"),
            crate::TurnPageStart::Before(run_id) => {
                format!("/rpc/tasks/{task_id}/turns?limit={limit}&before={run_id}")
            }
            crate::TurnPageStart::Through(run_id) => {
                format!("/rpc/tasks/{task_id}/turns?limit={limit}&through={run_id}")
            }
        }
    }

    pub fn session_queue_stream(task_id: TaskId) -> String {
        format!("/streams/tasks/{task_id}/queue")
    }

    pub fn session_queue(task_id: TaskId) -> String {
        format!("/rpc/tasks/{task_id}/queue")
    }

    pub fn session_queue_item(task_id: TaskId, item_id: uuid::Uuid) -> String {
        format!("/rpc/tasks/{task_id}/queue/{item_id}")
    }

    pub fn session_queue_item_send(task_id: TaskId, item_id: uuid::Uuid) -> String {
        format!("/rpc/tasks/{task_id}/queue/{item_id}/send")
    }

    pub fn run_logs_stream(run_id: RunId) -> String {
        format!("/streams/task-runs/{run_id}/logs")
    }

    pub fn project_repo_events_stream(project_id: ProjectId) -> String {
        format!("/streams/projects/{project_id}/repo-events")
    }

    pub fn run_repo_events_stream(run_id: RunId) -> String {
        format!("/streams/task-runs/{run_id}/repo-events")
    }

    pub fn run_diff_stream(run_id: RunId, stats_only: Option<bool>) -> String {
        run_diff_stream_scoped(run_id, stats_only, None)
    }

    pub fn run_diff_stream_scoped(
        run_id: RunId,
        stats_only: Option<bool>,
        scope: Option<crate::DiffScope>,
    ) -> String {
        let path = format!("/rpc/task-runs/{run_id}/diff");
        let mut query = Vec::new();
        if let Some(stats) = stats_only {
            query.push(format!("stats_only={stats}"));
        }
        if let Some(scope) = scope {
            query.push(format!("scope={}", scope.as_str()));
        }
        if query.is_empty() {
            path
        } else {
            format!("{path}?{}", query.join("&"))
        }
    }

    pub fn project_binary_file(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/binary-file")
    }

    pub fn run_binary_file(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/binary-file")
    }

    pub fn project_asset(project_id: ProjectId) -> String {
        format!("/rpc/projects/{project_id}/asset")
    }

    pub fn run_asset(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/asset")
    }

    /// Path-based asset endpoint for arbitrary workspace roots. The root
    /// travels base64url-encoded as a single segment so it keeps its leading
    /// slash; the remainder stays a real path hierarchy.
    pub fn workspace_asset(encoded_root: &str) -> String {
        format!("/rpc/filesystem/workspace-asset/{encoded_root}")
    }

    pub fn workspace_entries() -> &'static str {
        "/rpc/filesystem/workspace-entries"
    }
    pub fn workspace_file() -> &'static str {
        "/rpc/filesystem/workspace-file"
    }
    pub fn workspace_file_events() -> &'static str {
        "/rpc/filesystem/workspace-file-events"
    }

    /// Binary content of a file under an arbitrary workspace root, addressed
    /// by the `abs_path` and `relative_path` query pair.
    pub fn workspace_binary_file() -> &'static str {
        "/rpc/filesystem/workspace-binary-file"
    }

    pub fn run_cancel(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/cancel")
    }

    pub fn run_with_task(run_id: RunId) -> String {
        format!("/rpc/task-runs/{run_id}/with-task")
    }

    pub fn approval_respond(approval_id: &str) -> String {
        format!("/rpc/approvals/{approval_id}/respond")
    }

    pub fn approval(approval_id: &str) -> String {
        format!("/rpc/approvals/{approval_id}")
    }
}

pub use approvals::*;
pub use automations::*;
pub use catalog::{
    catalog, typed_binding, ContractCatalog, HttpMethod, RouteSpec, SupportLevel, Transport,
    TypedRouteBinding, CONTRACT_REV, SOURCE_COMMIT, TYPED_ROUTE_BINDINGS,
};
pub use cbase::*;
pub use config::*;
pub use diagnostics::*;
pub use directory_map::*;
pub use filesystem::*;
pub use git::*;
pub use images::*;
pub use instance::*;
pub use keyed_stream::{KeyedEvent, KeyedPatchReader};
pub use merges::*;
pub use projects::*;
pub use realtime::*;
pub use remote_hosts::*;
pub use run_window::{RunWindow, WindowRow};
pub use sessions_events::*;
pub use skills::*;
pub use stream::StreamFrame;
pub use task_runs::*;
pub use tasks::*;
pub use types::*;

#[cfg(test)]
mod path_tests {
    use super::{catalog, paths, HttpMethod};

    #[test]
    fn typed_vertical_slice_paths_exist_in_generated_catalog() {
        let task_id = crate::TaskId::from_uuid(uuid::Uuid::nil());
        for (method, template) in [
            (HttpMethod::Get, paths::HEALTH),
            (HttpMethod::Get, paths::PROJECTS),
            (HttpMethod::Post, paths::ENSURE_PROJECT),
            (HttpMethod::Post, paths::GENERAL_PROJECT),
            (HttpMethod::Post, paths::TASKS),
            (HttpMethod::Get, "/rpc/projects/:project_id/entries"),
            (HttpMethod::Get, "/rpc/projects/:project_id/search"),
            (HttpMethod::Get, "/rpc/projects/:project_id/git/branches"),
            (HttpMethod::Post, "/rpc/projects/:project_id/git/init"),
            (HttpMethod::Get, paths::SKILLS),
            (HttpMethod::Get, paths::EXECUTOR_PROFILE),
            (HttpMethod::Get, paths::EXECUTOR_PI_MODELS),
            (HttpMethod::Get, paths::EXECUTOR_PI_CREDENTIALS),
            (HttpMethod::Put, paths::EXECUTOR_PI_API_KEY),
            (HttpMethod::Delete, paths::EXECUTOR_PI_API_KEY),
            (HttpMethod::Get, paths::PREFERENCES_MERGE),
            (HttpMethod::Put, paths::PREFERENCES_MERGE),
            (HttpMethod::Get, paths::DEVELOPER_WORKTREE_INFO),
            (HttpMethod::Get, paths::DEVELOPER_WORKTREE_SIZES),
            (HttpMethod::Post, paths::DEVELOPER_WORKTREE_CLEANUP),
            (HttpMethod::Get, paths::FLAGS_REGISTRY),
            (HttpMethod::Post, paths::IMAGES_UPLOAD),
            (HttpMethod::Get, paths::IMAGES_METADATA),
            (HttpMethod::Delete, "/rpc/images/:id"),
            (HttpMethod::Post, "/rpc/tasks/:id/images/upload"),
            (HttpMethod::Post, "/rpc/task-runs/:id/images/upload"),
            (HttpMethod::Post, "/rpc/tasks/:id/messages"),
            (HttpMethod::Get, "/rpc/tasks/:id/last-message"),
            (HttpMethod::Get, "/rpc/tasks/:id/pending-question"),
            (HttpMethod::Post, "/rpc/tasks/:id/fork"),
            (HttpMethod::Patch, "/rpc/tasks/:id/status"),
            (HttpMethod::Patch, "/rpc/tasks/:id/title"),
            (HttpMethod::Post, "/rpc/tasks/:id/cancel"),
            (HttpMethod::Post, "/rpc/task-runs/:id/cancel"),
            (HttpMethod::Post, "/rpc/approvals/:id/respond"),
            (HttpMethod::Get, paths::TASK_STREAM),
            (HttpMethod::Get, paths::TASK_DRAFT_STREAM),
            (HttpMethod::Get, "/streams/tasks/:task_id/runs"),
            (HttpMethod::Get, "/streams/tasks/:task_id/sessions"),
            (HttpMethod::Get, "/streams/task-runs/:id/logs"),
        ] {
            assert!(catalog().route(method, template).is_some(), "{template}");
        }
        assert_eq!(
            paths::project_entries(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/rpc/projects/00000000-0000-0000-0000-000000000000/entries"
        );
        assert_eq!(
            paths::project_search(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/rpc/projects/00000000-0000-0000-0000-000000000000/search"
        );
        assert_eq!(
            paths::project_git_branches(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/rpc/projects/00000000-0000-0000-0000-000000000000/git/branches"
        );
        assert_eq!(
            paths::project_git_init(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/rpc/projects/00000000-0000-0000-0000-000000000000/git/init"
        );
        assert_eq!(
            paths::task_messages(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/messages"
        );
        assert_eq!(
            paths::image(uuid::Uuid::nil()),
            "/rpc/images/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            paths::task_image_upload(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/images/upload"
        );
        assert_eq!(
            paths::task_last_message(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/last-message"
        );
        assert_eq!(
            paths::task_exchanges(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/exchanges"
        );
        assert_eq!(
            paths::task_session_exchange(task_id, uuid::Uuid::nil()),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/exchanges/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            paths::task_context_refs(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/context-refs"
        );
        assert_eq!(
            paths::task_referenced_by(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/referenced-by"
        );
        assert_eq!(
            paths::task_pending_question(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/pending-question"
        );
        assert_eq!(
            paths::task_fork(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/fork"
        );
        assert_eq!(
            paths::task_title(task_id),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/title"
        );
        assert_eq!(
            paths::run_cancel(crate::RunId::from_uuid(uuid::Uuid::nil())),
            "/rpc/task-runs/00000000-0000-0000-0000-000000000000/cancel"
        );
        assert_eq!(
            paths::run_with_task(crate::RunId::from_uuid(uuid::Uuid::nil())),
            "/rpc/task-runs/00000000-0000-0000-0000-000000000000/with-task"
        );
        assert_eq!(
            paths::task_sessions_stream(task_id, None),
            "/streams/tasks/00000000-0000-0000-0000-000000000000/sessions"
        );
        assert_eq!(
            paths::task_sessions_stream(task_id, Some(50)),
            "/streams/tasks/00000000-0000-0000-0000-000000000000/sessions?window=50"
        );
        assert_eq!(
            paths::task_runs_stream(task_id, Some(50)),
            "/streams/tasks/00000000-0000-0000-0000-000000000000/runs?window=50"
        );
        let run_id = crate::RunId::from_uuid(uuid::Uuid::nil());
        assert_eq!(
            paths::task_turns(task_id, crate::TurnPageStart::Before(run_id), 50),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/turns?limit=50&before=00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            paths::task_turns(task_id, crate::TurnPageStart::Through(run_id), 5),
            "/rpc/tasks/00000000-0000-0000-0000-000000000000/turns?limit=5&through=00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            paths::task_drafts_stream(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/streams/task-drafts?project_id=00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            paths::approval_respond("approval-1"),
            "/rpc/approvals/approval-1/respond"
        );
        assert_eq!(
            paths::project_repo_events_stream(crate::ProjectId::from_uuid(uuid::Uuid::nil())),
            "/streams/projects/00000000-0000-0000-0000-000000000000/repo-events"
        );
        assert_eq!(
            paths::run_repo_events_stream(crate::RunId::from_uuid(uuid::Uuid::nil())),
            "/streams/task-runs/00000000-0000-0000-0000-000000000000/repo-events"
        );
        assert_eq!(
            paths::run_diff_stream(crate::RunId::from_uuid(uuid::Uuid::nil()), Some(true)),
            "/rpc/task-runs/00000000-0000-0000-0000-000000000000/diff?stats_only=true"
        );
    }
}
