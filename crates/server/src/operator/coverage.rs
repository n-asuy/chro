//! Where every GUI endpoint's operation lives for agents.
//!
//! Each route the app's own UI calls is listed with its destination: the
//! operator API route that does the same, the agent's own tools in the
//! session's worktree (`Leaf`), deliberately out of agents' reach
//! (`Excluded`, with the reason), or the app's plumbing (`Internal`). The
//! tests read the route sources, so a new GUI endpoint fails them until
//! someone decides where its operation lives (docs/20260721, section 7.6).

use server_contract::operator::routes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// The operator API route that does the same.
    Operator(&'static str),
    /// The agent does it with its own tools: git, the shell, its browser.
    Leaf,
    /// Kept out of agents' reach on purpose.
    Excluded(&'static str),
    /// The app's plumbing: live feeds, assets, UI state, bookkeeping.
    Internal,
}

use Destination::*;

/// (source file under `crates/server/src/`, route as written there, where it lives)
pub(crate) const GUI_ROUTES: &[(&str, &str, Destination)] = &[
    (
        "routes/rpc/plugins.rs",
        "/plugins/:project_id",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/plugins.rs",
        "/plugins/trust",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/plugins.rs",
        "/plugins/enabled",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/plugins.rs",
        "/plugins/settings",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/plugins.rs",
        "/plugins/secret",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/plugins.rs",
        "/plugins/try",
        Excluded("plugin trust and configuration belong to the owner"),
    ),
    (
        "routes/rpc/automations.rs",
        "/automations/:id/plugin-webhook",
        Excluded("only signed plugin deliveries"),
    ),
    (
        "routes/rpc/quiesce.rs",
        "/quiesce",
        Excluded("instance lifecycle belongs to the instance operator"),
    ),
    (
        "routes/rpc/quiesce.rs",
        "/resume",
        Excluded("instance lifecycle belongs to the instance operator"),
    ),
    (
        "routes/rpc/agent_sign_in.rs",
        "/agent-sign-in",
        Excluded("signing in to an agent is the person's own act"),
    ),
    (
        "routes/rpc/agent_sign_in.rs",
        "/agent-sign-in/:agent/start",
        Excluded("signing in to an agent is the person's own act"),
    ),
    (
        "routes/rpc/agent_sign_in.rs",
        "/agent-sign-in/:agent/code",
        Excluded("signing in to an agent is the person's own act"),
    ),
    (
        "routes/rpc/agent_sign_in.rs",
        "/agent-sign-in/:agent/cancel",
        Excluded("signing in to an agent is the person's own act"),
    ),
    (
        "routes/rpc/approvals.rs",
        "/approvals",
        Operator(routes::APPROVALS.template),
    ),
    (
        "routes/rpc/approvals.rs",
        "/approvals/:id",
        Operator(routes::APPROVAL.template),
    ),
    (
        "routes/rpc/approvals.rs",
        "/approvals/:id/respond",
        Operator(routes::APPROVAL_RESPOND.template),
    ),
    ("routes/rpc/asset_response.rs", "/preview", Leaf),
    (
        "routes/rpc/asset_response.rs",
        "/preview/:capability/*relative_path",
        Leaf,
    ),
    (
        "routes/rpc/automations.rs",
        "/automation-slack-connections",
        Excluded("only the person manages automation connector credentials"),
    ),
    (
        "routes/rpc/automations.rs",
        "/automation-slack-connections/:workspace",
        Excluded("only the person manages automation connector credentials"),
    ),
    (
        "routes/rpc/automations.rs",
        "/automation-webhook-keys",
        Excluded("only the person manages automation connector credentials"),
    ),
    (
        "routes/rpc/automations.rs",
        "/automation-webhook-keys/:key_id",
        Excluded("only the person manages automation connector credentials"),
    ),
    (
        "routes/rpc/automations.rs",
        "/automations",
        Operator(routes::AUTOMATION_CREATE.template),
    ),
    (
        "routes/rpc/automations.rs",
        "/automations/:id",
        Operator(routes::AUTOMATION_UPDATE.template),
    ),
    (
        "routes/rpc/automations.rs",
        "/automations/:id/run",
        Operator(routes::AUTOMATION_RUN.template),
    ),
    (
        "routes/rpc/automations.rs",
        "/automations/:id/read",
        Internal,
    ),
    (
        "routes/rpc/cbase.rs",
        "/projects/:project_id/cbase/query",
        Leaf,
    ),
    (
        "routes/rpc/cbase.rs",
        "/projects/:project_id/cbase/persist",
        Leaf,
    ),
    (
        "routes/rpc/cbase.rs",
        "/projects/:project_id/cbase/set-property",
        Leaf,
    ),
    (
        "routes/rpc/cli_status.rs",
        "/cli-status",
        Operator(routes::AGENTS.template),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm/wake",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm/sleep",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm/resize",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm/reset",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/vm/agent-sign-in/:agent/:action",
        Excluded("the owner manages the shared Cloud machine and its sign-ins"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/status",
        Excluded("the cloud sign-in is the person's own"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/login",
        Excluded("signing in to cloud is the person's own act"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/logout",
        Excluded("signing in to cloud is the person's own act"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/cancel",
        Excluded("signing in to cloud is the person's own act"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/repositories/:id/start",
        Internal,
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id",
        Excluded("where a session runs and moving it are not in the CLI yet"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/screen",
        Excluded("the cloud machine's screen is for a person to look at"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/agent-sign-in",
        Excluded("signing in to an agent is the person's own act"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/agent-sign-in/:agent/:action",
        Excluded("signing in to an agent is the person's own act"),
    ),
    ("routes/rpc/cloud.rs", "/cloud/runs/:id/snapshot", Internal),
    ("routes/rpc/cloud.rs", "/cloud/runs/:id/result", Internal),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/waiting-result",
        Operator(routes::SESSION_CLOUD_RESULT.template),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/waiting-result/resolution",
        Operator(routes::SESSION_CLOUD_RESOLVE.template),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/location",
        Excluded("where a session runs and moving it are not in the CLI yet"),
    ),
    (
        "routes/rpc/cloud.rs",
        "/cloud/sessions/:task_id/agent-session",
        Internal,
    ),
    ("routes/rpc/cloud.rs", "/cloud/runs/:id/diff", Internal),
    (
        "routes/rpc/config.rs",
        "/preferences",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/config.rs",
        "/preferences/editor",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/config.rs",
        "/preferences/appearance",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/config.rs",
        "/preferences/notifications",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/config.rs",
        "/preferences/merge",
        Operator(routes::SETTING_UPDATE.template),
    ),
    ("routes/rpc/config.rs", "/ui-state", Internal),
    (
        "routes/rpc/config.rs",
        "/mcp-config",
        Excluded("MCP servers run commands for every agent"),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/install-status",
        Operator(routes::AGENTS.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/mcp-status",
        Operator(routes::AGENT_MCP.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/models",
        Operator(routes::AGENTS.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/pi/models",
        Operator(routes::AGENTS.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/antigravity/models",
        Operator(routes::AGENTS.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/pi/credentials",
        Excluded("lists secrets"),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/pi/api-key",
        Excluded("a secret"),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/profile",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/launch-settings",
        Excluded(
            "extra CLI flags for every agent on this machine; an agent could lift its own limits",
        ),
    ),
    (
        "routes/rpc/config.rs",
        "/executor/question-tool",
        Excluded("changes how every agent asks the person"),
    ),
    (
        "routes/rpc/developer.rs",
        "/developer/worktree-info",
        Operator(routes::WORKTREES.template),
    ),
    (
        "routes/rpc/developer.rs",
        "/developer/worktree-sizes",
        Operator(routes::WORKTREES.template),
    ),
    (
        "routes/rpc/developer.rs",
        "/developer/worktree-cleanup",
        Operator(routes::WORKTREES_CLEAN.template),
    ),
    (
        "routes/rpc/developer.rs",
        "/developer/archived-worktrees",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/developer.rs",
        "/developer/merge-auto-archive",
        Operator(routes::SETTING_UPDATE.template),
    ),
    (
        "routes/rpc/directory_map.rs",
        "/projects/:project_id/tree",
        Leaf,
    ),
    (
        "routes/rpc/directory_map.rs",
        "/projects/:project_id/tree-events",
        Leaf,
    ),
    (
        "routes/rpc/directory_map.rs",
        "/path-index-events",
        Internal,
    ),
    ("routes/rpc/events.rs", "/events", Internal),
    ("routes/rpc/events.rs", "/events/ui", Internal),
    ("routes/rpc/filesystem.rs", "/filesystem/directory", Leaf),
    ("routes/rpc/filesystem.rs", "/filesystem/cwd", Leaf),
    (
        "routes/rpc/filesystem.rs",
        "/filesystem/workspace-entries",
        Leaf,
    ),
    (
        "routes/rpc/filesystem.rs",
        "/filesystem/workspace-file",
        Leaf,
    ),
    (
        "routes/rpc/filesystem.rs",
        "/filesystem/workspace-file-events",
        Leaf,
    ),
    (
        "routes/rpc/filesystem.rs",
        "/filesystem/workspace-binary-file",
        Leaf,
    ),
    (
        "routes/rpc/filesystem.rs",
        "/filesystem/workspace-asset/:encoded_root/*relative_path",
        Leaf,
    ),
    ("routes/rpc/flags.rs", "/flags/registry", Internal),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/status",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/decorated-tree",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/branches",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/branch",
        Leaf,
    ),
    ("routes/rpc/git.rs", "/projects/:project_id/git/stage", Leaf),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/unstage",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/commit",
        Leaf,
    ),
    ("routes/rpc/git.rs", "/projects/:project_id/git/diff", Leaf),
    ("routes/rpc/git.rs", "/projects/:project_id/git/push", Leaf),
    ("routes/rpc/git.rs", "/projects/:project_id/git/pull", Leaf),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/discard",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/discard-files",
        Leaf,
    ),
    ("routes/rpc/git.rs", "/projects/:project_id/git/init", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/status", Leaf),
    (
        "routes/rpc/git.rs",
        "/task-runs/:id/git/decorated-tree",
        Leaf,
    ),
    ("routes/rpc/git.rs", "/task-runs/:id/git/branches", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/branch", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/stage", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/unstage", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/commit", Leaf),
    (
        "routes/rpc/git.rs",
        "/task-runs/:id/git/commit-message",
        Leaf,
    ),
    (
        "routes/rpc/git.rs",
        "/projects/:project_id/git/commit-message",
        Leaf,
    ),
    ("routes/rpc/git.rs", "/task-runs/:id/git/diff", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/push", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/pull", Leaf),
    ("routes/rpc/git.rs", "/task-runs/:id/git/discard", Leaf),
    (
        "routes/rpc/git.rs",
        "/task-runs/:id/git/discard-files",
        Leaf,
    ),
    (
        "routes/rpc/images.rs",
        "/images/upload",
        Operator(routes::IMAGE_UPLOAD.template),
    ),
    ("routes/rpc/images.rs", "/images/metadata", Internal),
    ("routes/rpc/images.rs", "/images/:id/file", Internal),
    ("routes/rpc/images.rs", "/images/:id", Internal),
    (
        "routes/rpc/merges.rs",
        "/tasks/:task_id/merges",
        Operator(routes::SESSION.template),
    ),
    ("routes/rpc/parity_fixture.rs", "/parity/fixture", Internal),
    (
        "routes/rpc/projects.rs",
        "/projects",
        Operator(routes::PROJECTS.template),
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/ensure",
        Operator(routes::PROJECT_ENSURE.template),
    ),
    ("routes/rpc/projects.rs", "/projects/general", Internal),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/issues",
        Excluded("the issue picker reads the person's external accounts"),
    ),
    (
        "routes/rpc/projects.rs",
        "/issue-accounts/:provider",
        Excluded("only the person manages issue tracker credentials"),
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id",
        Operator(routes::PROJECT.template),
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/entries",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/media",
        Leaf,
    ),
    ("routes/rpc/projects.rs", "/projects/:project_id/file", Leaf),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/binary-file",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/asset/*relative_path",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/directory",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/rename",
        Leaf,
    ),
    ("routes/rpc/projects.rs", "/projects/:project_id/copy", Leaf),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/search",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/resolve-file",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/probe-paths",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/reveal-in-finder",
        Leaf,
    ),
    (
        "routes/rpc/projects.rs",
        "/projects/:project_id/badge-color",
        Internal,
    ),
    (
        "routes/rpc/remote_hosts.rs",
        "/remote-hosts",
        Operator(routes::HOST_ADD.template),
    ),
    (
        "routes/rpc/remote_hosts.rs",
        "/remote-hosts/:id",
        Operator(routes::HOST_UPDATE.template),
    ),
    (
        "routes/rpc/remote_hosts.rs",
        "/remote-hosts/:id/check",
        Operator(routes::HOST_CHECK.template),
    ),
    (
        "routes/rpc/remote_hosts.rs",
        "/remote-hosts/turns/:run_id",
        Internal,
    ),
    (
        "routes/rpc/remote_hosts.rs",
        "/remote-hosts/turns/:run_id/reconnect",
        Internal,
    ),
    (
        "routes/rpc/reply_images.rs",
        "/tasks/:id/reply-image",
        Internal,
    ),
    (
        "routes/rpc/session_list.rs",
        "/session-list",
        Operator(routes::SESSIONS.template),
    ),
    (
        "routes/rpc/sessions.rs",
        "/projects/:project_id/sessions",
        Operator(routes::SESSIONS.template),
    ),
    (
        "routes/rpc/sessions.rs",
        "/sessions",
        Operator(routes::SESSIONS.template),
    ),
    (
        "routes/rpc/sessions.rs",
        "/tasks",
        Operator(routes::SESSIONS.template),
    ),
    ("routes/rpc/skills.rs", "/skills", Leaf),
    ("routes/rpc/skills.rs", "/projects/:project_id/skill", Leaf),
    (
        "routes/rpc/skills.rs",
        "/projects/:project_id/skills/readable",
        Leaf,
    ),
    ("routes/rpc/task_runs.rs", "/executions/claude", Internal),
    ("routes/rpc/task_runs.rs", "/task-runs/:id/git", Leaf),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/cancel",
        Operator(routes::SESSION_CANCEL.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/fork",
        Operator(routes::SESSION_FORK.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/fork",
        Operator(routes::SESSION_FORK.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/delegate",
        Operator(routes::SESSION_DELEGATE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/messages",
        Operator(routes::SESSION_SEND.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/queue",
        Operator(routes::SESSION.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/queue/:item_id",
        Operator(routes::SESSION_UNQUEUE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/queue/:item_id/send",
        Operator(routes::SESSION_SEND.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/diff",
        Operator(routes::SESSION_DIFF.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/transcript",
        Operator(routes::SESSION_TRANSCRIPT.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/cancel",
        Operator(routes::SESSION_CANCEL.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/diff",
        Operator(routes::SESSION_DIFF.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/merge",
        Operator(routes::SESSION_MERGE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/rebase",
        Operator(routes::SESSION_REBASE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/worktree-deleted",
        Internal,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/merge",
        Operator(routes::SESSION_MERGE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/rebase",
        Operator(routes::SESSION_REBASE.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/conflicts/abort",
        Operator(routes::SESSION_REBASE_ABORT.template),
    ),
    ("routes/rpc/task_runs.rs", "/task-runs/:id/branches", Leaf),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/branch-status",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/with-task",
        Internal,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/images/upload",
        Operator(routes::IMAGE_UPLOAD.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/binary-file",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/asset/*relative_path",
        Leaf,
    ),
    ("routes/rpc/task_runs.rs", "/task-runs/:id/file", Leaf),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/file-events",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/resolve-file",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/probe-paths",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/absolute-path",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/reveal-in-finder",
        Leaf,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/:id/entries",
        Operator(routes::SESSION_ENTRIES.template),
    ),
    ("routes/rpc/task_runs.rs", "/task-runs/:id/media", Leaf),
    (
        "routes/rpc/task_runs.rs",
        "/task-runs/by-session/:session_id",
        Internal,
    ),
    (
        "routes/rpc/task_runs.rs",
        "/projects/:project_id/active-run",
        Operator(routes::SESSIONS.template),
    ),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/runs",
        Operator(routes::SESSION.template),
    ),
    ("routes/rpc/task_runs.rs", "/tasks/:id/turns", Internal),
    ("routes/rpc/task_runs.rs", "/tasks/:id/images", Internal),
    (
        "routes/rpc/task_runs.rs",
        "/tasks/:id/images/upload",
        Operator(routes::IMAGE_UPLOAD.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks",
        Operator(routes::SESSION_CREATE.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/reorder",
        Excluded("the order of rows a person arranged by hand"),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/context-refs",
        Operator(routes::SESSION_REFS.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/referenced-by",
        Operator(routes::SESSION_REFS.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id",
        Operator(routes::SESSION_DELETE.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/delete-plan",
        Operator(routes::SESSION_DELETE_PLAN.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/status",
        Operator(routes::SESSION_UPDATE.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/title",
        Operator(routes::SESSION_UPDATE.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/icon",
        Operator(routes::SESSION_UPDATE.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/last-message",
        Operator(routes::SESSION_ENTRIES.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/exchanges",
        Operator(routes::SESSION_ENTRIES.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/exchanges/:session_id",
        Operator(routes::SESSION_ENTRIES.template),
    ),
    (
        "routes/rpc/tasks.rs",
        "/tasks/:id/pending-question",
        Operator(routes::APPROVALS.template),
    ),
    ("routes/rpc/tasks.rs", "/tasks/:id/probe-paths", Internal),
    (
        "routes/rpc/workspace.rs",
        "/projects/:project_id/file-events",
        Leaf,
    ),
    ("routes/streams.rs", "/tasks", Internal),
    ("routes/streams.rs", "/session-list", Internal),
    ("routes/streams.rs", "/tasks/:task_id/runs", Internal),
    ("routes/streams.rs", "/tasks/:task_id/sessions", Internal),
    ("routes/streams.rs", "/tasks/:task_id/queue", Internal),
    ("routes/streams.rs", "/task-runs/:id/logs", Internal),
    ("routes/streams.rs", "/task-runs/:id/repo-events", Internal),
    (
        "routes/streams.rs",
        "/projects/:project_id/repo-events",
        Internal,
    ),
    ("routes/streams.rs", "/task-drafts", Internal),
    ("routes/git_http.rs", "/:session/info/refs", Internal),
    ("routes/git_http.rs", "/:session/git-upload-pack", Internal),
    ("routes/git_http.rs", "/:session/git-receive-pack", Internal),
    ("routes/git_http.rs", "/:session/lfs/:oid", Internal),
    (
        "mobile/routes.rs",
        "/mobile/interfaces",
        Excluded("pairing needs the phone to scan a code on screen"),
    ),
    (
        "mobile/routes.rs",
        "/mobile/address-preference",
        Excluded("pairing needs the phone to scan a code on screen"),
    ),
    (
        "mobile/routes.rs",
        "/mobile/pairing-offer",
        Excluded("pairing needs the phone to scan a code on screen"),
    ),
    (
        "mobile/routes.rs",
        "/mobile/screen/:id",
        Excluded("only the desktop UI can share a screen with a phone"),
    ),
    (
        "mobile/routes.rs",
        "/mobile/devices",
        Operator(routes::DEVICES.template),
    ),
    (
        "mobile/routes.rs",
        "/mobile/devices/:id",
        Operator(routes::DEVICE_REVOKE.template),
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const SOURCES: &[&str] = &[
        "routes/rpc",
        "routes/streams.rs",
        "routes/git_http.rs",
        "mobile/routes.rs",
    ];

    /// Route templates written as `.route("...")` outside test modules.
    fn routes_in(source: &str) -> Vec<String> {
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        let mut found = Vec::new();
        let mut rest = code;
        while let Some(at) = rest.find(".route(") {
            rest = rest[at + ".route(".len()..].trim_start();
            if let Some(quoted) = rest.strip_prefix('"') {
                if let Some(end) = quoted.find('"') {
                    found.push(quoted[..end].to_string());
                }
            }
        }
        found
    }

    fn gui_routes_in_source() -> BTreeSet<(String, String)> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        for source in SOURCES {
            let path = src.join(source);
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).unwrap() {
                    let file = entry.unwrap().path();
                    if file.extension().is_some_and(|ext| ext == "rs") {
                        files.push(file);
                    }
                }
            } else {
                files.push(path);
            }
        }
        let mut routes = BTreeSet::new();
        for file in files {
            let name = file
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            for template in routes_in(&std::fs::read_to_string(&file).unwrap()) {
                routes.insert((name.clone(), template));
            }
        }
        routes
    }

    #[test]
    fn every_gui_route_has_a_destination_and_no_listed_route_is_gone() {
        let in_source = gui_routes_in_source();
        let listed: BTreeSet<(String, String)> = GUI_ROUTES
            .iter()
            .map(|(file, template, _)| (file.to_string(), template.to_string()))
            .collect();
        let unlisted: Vec<_> = in_source.difference(&listed).collect();
        assert!(
            unlisted.is_empty(),
            "GUI routes without a destination; add them to GUI_ROUTES: {unlisted:?}"
        );
        let gone: Vec<_> = listed.difference(&in_source).collect();
        assert!(gone.is_empty(), "listed routes no longer exist: {gone:?}");
        assert_eq!(listed.len(), GUI_ROUTES.len(), "a route is listed twice");
    }

    #[test]
    fn every_operator_destination_is_a_mounted_operator_route() {
        let operator: BTreeSet<&str> = routes::all().into_iter().map(|(_, t)| t).collect();
        for (file, template, destination) in GUI_ROUTES {
            if let Operator(v1) = destination {
                assert!(operator.contains(v1), "{file} {template} -> {v1}");
            }
        }
    }

    #[test]
    fn the_scanner_reads_multi_line_routes() {
        let source = r#"
            Router::new()
                .route("/a", get(a))
                .route(
                    "/b/:id",
                    post(b),
                )
            #[cfg(test)]
            .route("/test-only", get(t))
        "#;
        assert_eq!(routes_in(source), ["/a", "/b/:id"]);
    }
}
