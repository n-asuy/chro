//! The endpoints a paired phone may call, as `(method, route template)`.
//!
//! Templates are spelled exactly as the router mounts them, because the
//! check runs inside the router against the matched route
//! ([`axum::extract::MatchedPath`]): a request is admitted only when the
//! handler that would answer it is listed here. No separate path matcher can
//! disagree with routing.
//!
//! The list covers what the phone's screens need and nothing else. Never
//! listed: developer and maintenance tools (`/rpc/developer/*`,
//! `/rpc/dev-events`), raw execution control (`/rpc/executions/*`, run status
//! and git bookkeeping patches), the app event bus (`/rpc/events*`), the
//! instance lifecycle control (`/rpc/quiesce`, `/rpc/resume`), host filesystem browsing
//! (`/rpc/filesystem/*`, absolute paths, reveal-in-Finder), secrets
//! (`/rpc/executor/pi/api-key`), agent launch arguments (arbitrary CLI flags
//! for processes on the host: `/rpc/executor/launch-settings`; their question
//! tool half is `/rpc/executor/question-tool`), the cloud session transport
//! (`/rpc/cloud/repositories/*`, `/rpc/cloud/runs/*`, `/git/*`; the sign-in
//! and session location and waiting-result reads are listed), creating
//! and deleting automations (the phone runs, pauses and resumes them), and the
//! pairing API itself (`/rpc/mobile/*`).
//!
//! Pushing, merging or rebasing, and answering an approval also need the
//! [`Scope`] the device was granted at pairing; devices paired before scopes
//! existed hold every scope.
//!
//! Adding an entry is compatible and does not change the API generation;
//! removing one or changing a listed endpoint's types is a breaking change
//! (see `schema_lock`).

use axum::http::Method;
use mobile_link::Scope;

/// The phone screen family an endpoint serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Surface {
    /// Session list: projects, sections, rows, row menus.
    Sessions,
    /// A session's conversation, runs, history and relations.
    Conversation,
    /// The composer: send, queue, attachments, refs, runtime options.
    Composer,
    /// Questions and approvals raised by a running agent.
    Approvals,
    /// Files and Search in the right-dock sheet, file detail.
    Files,
    /// Source Control: status, staging, commit, push/pull, merge/rebase.
    SourceControl,
    /// The editor and structured views of an opened file.
    Editor,
    /// Images and media of a project or run.
    Gallery,
    /// Scheduled automations: their runs in a conversation, Run now, pause.
    Automations,
    /// Shared settings.
    Settings,
    /// Agent CLI status, usage meter and feature flags.
    System,
}

pub(crate) struct Allowed {
    pub method: Method,
    pub template: &'static str,
    /// The screen family that needs the endpoint. Only the coverage tests
    /// read it; it keeps the table reviewable by screen.
    #[cfg_attr(not(test), allow(dead_code))]
    pub surface: Surface,
    /// The scope a device must hold to call it, beyond being paired.
    pub scope: Option<Scope>,
}

const fn allow(method: Method, template: &'static str, surface: Surface) -> Allowed {
    Allowed {
        method,
        template,
        surface,
        scope: None,
    }
}

/// An endpoint only devices granted `scope` may call.
const fn scoped(method: Method, template: &'static str, surface: Surface, scope: Scope) -> Allowed {
    Allowed {
        method,
        template,
        surface,
        scope: Some(scope),
    }
}

use Surface::*;

const GET: Method = Method::GET;
const POST: Method = Method::POST;
const PUT: Method = Method::PUT;
const PATCH: Method = Method::PATCH;
const DELETE: Method = Method::DELETE;

pub(crate) const ALLOWLIST: &[Allowed] = &[
    // Operator API: everything but registering a project folder, which the
    // phone does through the desktop's own route (`/rpc/projects/ensure`).
    allow(GET, "/v1/status", System),
    allow(GET, "/v1/projects", Sessions),
    allow(GET, "/v1/projects/:project", Sessions),
    allow(GET, "/v1/sessions", Sessions),
    allow(POST, "/v1/sessions", Composer),
    allow(GET, "/v1/sessions/:session", Conversation),
    allow(PATCH, "/v1/sessions/:session", Sessions),
    allow(POST, "/v1/sessions/:session/delegations", Conversation),
    allow(POST, "/v1/sessions/:session/forks", Sessions),
    allow(POST, "/v1/sessions/:session/messages", Composer),
    allow(GET, "/v1/sessions/:session/wait", Conversation),
    allow(GET, "/v1/sessions/:session/entries", Conversation),
    allow(GET, "/v1/sessions/:session/transcript", Conversation),
    allow(POST, "/v1/sessions/:session/cancel", Composer),
    allow(DELETE, "/v1/sessions/:session/queue/:message", Composer),
    allow(GET, "/v1/sessions/:session/refs", Conversation),
    allow(GET, "/v1/sessions/:session/diff", SourceControl),
    scoped(
        POST,
        "/v1/sessions/:session/merge",
        SourceControl,
        Scope::Integrate,
    ),
    scoped(
        POST,
        "/v1/sessions/:session/rebase",
        SourceControl,
        Scope::Integrate,
    ),
    allow(GET, "/v1/approvals", Approvals),
    allow(GET, "/v1/approvals/:approval", Approvals),
    scoped(
        POST,
        "/v1/approvals/:approval/respond",
        Approvals,
        Scope::Approve,
    ),
    // Session list.
    allow(GET, "/rpc/projects", Sessions),
    // The phone's own session list lookups (paging, search, archive); its
    // window streams on `/streams/session-list`.
    allow(GET, "/rpc/session-list", Sessions),
    allow(GET, "/rpc/projects/:project_id", Sessions),
    allow(POST, "/rpc/projects/general", Sessions),
    allow(POST, "/rpc/projects/:project_id/badge-color", Sessions),
    allow(GET, "/rpc/projects/:project_id/sessions", Sessions),
    allow(GET, "/rpc/projects/:project_id/active-run", Sessions),
    allow(PATCH, "/rpc/tasks/:id/status", Sessions),
    allow(PATCH, "/rpc/tasks/:id/title", Sessions),
    allow(POST, "/rpc/tasks/:id/fork", Sessions),
    allow(GET, "/rpc/tasks/:id/delete-plan", Sessions),
    allow(DELETE, "/rpc/tasks/:id", Sessions),
    allow(GET, "/rpc/tasks/:id/last-message", Sessions),
    // Shared UI state: pins, read marks, order, collapsed groups, open
    // project tabs, recent folders, onboarding completion.
    allow(GET, "/rpc/ui-state", Sessions),
    allow(PUT, "/rpc/ui-state", Sessions),
    // Opening a folder as a project. Listing folders is the only host
    // filesystem route a phone may call; a paired device can already start
    // an agent with a shell on the host, so names grant nothing more.
    allow(GET, "/rpc/filesystem/directory", Sessions),
    allow(POST, "/rpc/projects/ensure", Sessions),
    // Conversation.
    allow(GET, "/rpc/tasks/:id/exchanges", Conversation),
    allow(GET, "/rpc/tasks/:id/exchanges/:session_id", Conversation),
    allow(GET, "/rpc/tasks/:id/pending-question", Conversation),
    allow(GET, "/rpc/tasks/:id/context-refs", Conversation),
    allow(GET, "/rpc/tasks/:id/referenced-by", Conversation),
    allow(GET, "/rpc/tasks/:id/runs", Conversation),
    allow(GET, "/rpc/tasks/:id/turns", Conversation),
    allow(GET, "/rpc/tasks/:id/transcript", Conversation),
    allow(POST, "/rpc/tasks/:id/probe-paths", Conversation),
    allow(GET, "/rpc/task-runs/:id/with-task", Conversation),
    allow(GET, "/rpc/task-runs/by-session/:session_id", Conversation),
    allow(POST, "/rpc/task-runs/:id/fork", Conversation),
    allow(POST, "/rpc/tasks/:id/delegate", Conversation),
    // Composer.
    allow(GET, "/rpc/remote-hosts", Composer),
    allow(POST, "/rpc/tasks/:id/messages", Composer),
    allow(POST, "/rpc/tasks/:id/queue", Composer),
    allow(PUT, "/rpc/tasks/:id/queue", Composer),
    allow(PATCH, "/rpc/tasks/:id/queue/:item_id", Composer),
    allow(DELETE, "/rpc/tasks/:id/queue/:item_id", Composer),
    allow(POST, "/rpc/tasks/:id/queue/:item_id/send", Composer),
    allow(POST, "/rpc/tasks/:id/cancel", Composer),
    allow(POST, "/rpc/task-runs/:id/cancel", Composer),
    allow(POST, "/rpc/images/upload", Composer),
    allow(POST, "/rpc/tasks/:id/images/upload", Composer),
    allow(POST, "/rpc/task-runs/:id/images/upload", Composer),
    allow(GET, "/rpc/images/metadata", Composer),
    allow(GET, "/rpc/images/:id/file", Composer),
    allow(DELETE, "/rpc/images/:id", Composer),
    allow(GET, "/rpc/tasks/:id/images", Composer),
    // An image a reply of the session names by an absolute path outside every
    // checkout (`/tmp`, a tool's screenshot folder). Only image files the
    // session's own run logs name are served (`routes::rpc::reply_images`).
    allow(GET, "/rpc/tasks/:id/reply-image", Conversation),
    allow(GET, "/rpc/skills", Composer),
    // The `SKILL.md` of a skill registered for the project's checkout or the
    // user, by its id: the conversation opens a skill its prompts name. The
    // checkout is the project's own and no other file is read
    // (`skills::SkillRegistry::document`).
    allow(GET, "/rpc/projects/:project_id/skill", Conversation),
    // Which skills the conversation may open: summaries of the readable set,
    // apart from what the composer lists (`skills::SkillRegistry::readable`).
    allow(
        GET,
        "/rpc/projects/:project_id/skills/readable",
        Conversation,
    ),
    allow(GET, "/rpc/executor/profile", Composer),
    allow(GET, "/rpc/executor/models", Composer),
    allow(GET, "/rpc/executor/pi/models", Composer),
    allow(GET, "/rpc/executor/antigravity/models", Composer),
    // The phone displays the session location and any waiting result.
    allow(GET, "/rpc/cloud/sessions/:task_id", Conversation),
    allow(
        GET,
        "/rpc/cloud/sessions/:task_id/waiting-result",
        Conversation,
    ),
    // Preserve the existing handler's HTTP 403 for older phone clients.
    allow(
        POST,
        "/rpc/cloud/sessions/:task_id/waiting-result/resolution",
        Conversation,
    ),
    // Approvals and questions.
    allow(GET, "/rpc/approvals", Approvals),
    allow(GET, "/rpc/approvals/:id", Approvals),
    scoped(
        POST,
        "/rpc/approvals/:id/respond",
        Approvals,
        Scope::Approve,
    ),
    // Files and Search, for the project and for a run's worktree.
    allow(GET, "/rpc/projects/:project_id/entries", Files),
    allow(GET, "/rpc/projects/:project_id/file", Files),
    allow(GET, "/rpc/projects/:project_id/binary-file", Files),
    allow(GET, "/rpc/projects/:project_id/asset/*relative_path", Files),
    allow(GET, "/rpc/projects/:project_id/search", Files),
    allow(GET, "/rpc/projects/:project_id/resolve-file", Files),
    allow(POST, "/rpc/projects/:project_id/probe-paths", Files),
    allow(GET, "/rpc/projects/:project_id/tree", Files),
    allow(GET, "/rpc/task-runs/:id/entries", Files),
    allow(GET, "/rpc/task-runs/:id/file", Files),
    allow(GET, "/rpc/task-runs/:id/binary-file", Files),
    allow(GET, "/rpc/task-runs/:id/asset/*relative_path", Files),
    allow(GET, "/rpc/task-runs/:id/resolve-file", Files),
    allow(POST, "/rpc/task-runs/:id/probe-paths", Files),
    // The Files panel's actions: new folder, rename or move, duplicate,
    // delete. Paths stay inside the project.
    allow(POST, "/rpc/projects/:project_id/directory", Files),
    allow(POST, "/rpc/projects/:project_id/rename", Files),
    allow(POST, "/rpc/projects/:project_id/copy", Files),
    allow(DELETE, "/rpc/projects/:project_id/file", Files),
    // Editor: saving the open file and structured views.
    allow(PUT, "/rpc/projects/:project_id/file", Editor),
    allow(PUT, "/rpc/task-runs/:id/file", Editor),
    allow(POST, "/rpc/projects/:project_id/cbase/query", Editor),
    allow(POST, "/rpc/projects/:project_id/cbase/persist", Editor),
    allow(POST, "/rpc/projects/:project_id/cbase/set-property", Editor),
    // Gallery.
    allow(GET, "/rpc/projects/:project_id/media", Gallery),
    allow(GET, "/rpc/task-runs/:id/media", Gallery),
    // Source Control, for the project and for a run's worktree.
    allow(GET, "/rpc/projects/:project_id/git/status", SourceControl),
    allow(
        GET,
        "/rpc/projects/:project_id/git/decorated-tree",
        SourceControl,
    ),
    allow(GET, "/rpc/projects/:project_id/git/branches", SourceControl),
    allow(GET, "/rpc/projects/:project_id/git/branch", SourceControl),
    allow(GET, "/rpc/projects/:project_id/git/diff", SourceControl),
    allow(POST, "/rpc/projects/:project_id/git/stage", SourceControl),
    allow(POST, "/rpc/projects/:project_id/git/unstage", SourceControl),
    allow(POST, "/rpc/projects/:project_id/git/commit", SourceControl),
    allow(
        POST,
        "/rpc/projects/:project_id/git/commit-message",
        SourceControl,
    ),
    scoped(
        POST,
        "/rpc/projects/:project_id/git/push",
        SourceControl,
        Scope::Push,
    ),
    allow(POST, "/rpc/projects/:project_id/git/pull", SourceControl),
    allow(POST, "/rpc/projects/:project_id/git/discard", SourceControl),
    allow(
        POST,
        "/rpc/projects/:project_id/git/discard-files",
        SourceControl,
    ),
    allow(GET, "/rpc/task-runs/:id/git/status", SourceControl),
    allow(GET, "/rpc/task-runs/:id/git/decorated-tree", SourceControl),
    allow(GET, "/rpc/task-runs/:id/git/branches", SourceControl),
    allow(GET, "/rpc/task-runs/:id/git/branch", SourceControl),
    allow(GET, "/rpc/task-runs/:id/git/diff", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/stage", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/unstage", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/commit", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/commit-message", SourceControl),
    scoped(
        POST,
        "/rpc/task-runs/:id/git/push",
        SourceControl,
        Scope::Push,
    ),
    allow(POST, "/rpc/task-runs/:id/git/pull", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/discard", SourceControl),
    allow(POST, "/rpc/task-runs/:id/git/discard-files", SourceControl),
    allow(GET, "/rpc/task-runs/:id/branch-status", SourceControl),
    allow(GET, "/rpc/task-runs/:id/branches", SourceControl),
    allow(GET, "/rpc/tasks/:id/diff", SourceControl),
    scoped(
        POST,
        "/rpc/task-runs/:id/merge",
        SourceControl,
        Scope::Integrate,
    ),
    scoped(
        POST,
        "/rpc/task-runs/:id/rebase",
        SourceControl,
        Scope::Integrate,
    ),
    allow(POST, "/rpc/task-runs/:id/conflicts/abort", SourceControl),
    scoped(
        POST,
        "/rpc/tasks/:id/merge",
        SourceControl,
        Scope::Integrate,
    ),
    scoped(
        POST,
        "/rpc/tasks/:id/rebase",
        SourceControl,
        Scope::Integrate,
    ),
    allow(GET, "/rpc/tasks/:task_id/merges", SourceControl),
    // Shared settings. Theme, editor font size and notifications are kept
    // per device, on the phone.
    allow(GET, "/rpc/preferences", Settings),
    allow(PUT, "/rpc/preferences", Settings),
    allow(GET, "/rpc/preferences/editor", Settings),
    allow(PUT, "/rpc/preferences/editor", Settings),
    allow(GET, "/rpc/preferences/merge", Settings),
    allow(PUT, "/rpc/preferences/merge", Settings),
    allow(PUT, "/rpc/executor/profile", Settings),
    allow(GET, "/rpc/preferences/appearance", Settings),
    allow(PUT, "/rpc/preferences/appearance", Settings),
    allow(GET, "/rpc/mcp-config", Settings),
    allow(PUT, "/rpc/mcp-config", Settings),
    allow(GET, "/rpc/executor/mcp-status", Settings),
    allow(GET, "/rpc/executor/question-tool", Settings),
    allow(PUT, "/rpc/executor/question-tool", Settings),
    // The host's cloud sign-in. Its page opens on the host and the link to it
    // stays there (`routes::rpc::cloud`).
    allow(GET, "/rpc/cloud/status", Settings),
    allow(POST, "/rpc/cloud/login", Settings),
    allow(POST, "/rpc/cloud/cancel", Settings),
    allow(POST, "/rpc/cloud/logout", Settings),
    // Automations. Creating and deleting one stay on the desktop; the phone
    // sends `PATCH` with `enabled` only, to pause and resume.
    allow(GET, "/rpc/automations", Automations),
    allow(GET, "/rpc/automations/:id", Automations),
    allow(PATCH, "/rpc/automations/:id", Automations),
    allow(POST, "/rpc/automations/:id/run", Automations),
    allow(POST, "/rpc/automations/:id/read", Automations),
    // System.
    allow(GET, "/rpc/screen-frame", System),
    allow(GET, "/rpc/localhost-preview", Editor),
    allow(POST, "/rpc/localhost-preview", Editor),
    allow(GET, "/rpc/cli-status", System),
    allow(GET, "/rpc/executor/install-status", System),
    allow(GET, "/rpc/flags/registry", System),
];

/// The entry of the route matched as `template` with `method`, if listed.
pub(crate) fn entry(method: &Method, template: &str) -> Option<&'static Allowed> {
    ALLOWLIST
        .iter()
        .find(|entry| entry.method == *method && entry.template == template)
}

/// Whether the route matched as `template` with `method` is listed.
#[cfg(test)]
pub(crate) fn permits(method: &Method, template: &str) -> bool {
    entry(method, template).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Prefixes no listed template may start with. Pi's credentials stay on
    /// the host: the phone never sees or sets the API key. Agent launch
    /// arguments put arbitrary flags on host processes, so they stay desktop-only.
    const NEVER_ALLOWED_PREFIXES: &[&str] = &[
        "/rpc/developer",
        "/rpc/dev-events",
        "/rpc/executions",
        "/rpc/events",
        "/rpc/mobile",
        "/rpc/executor/pi/api-key",
        "/rpc/executor/pi/credentials",
        "/rpc/executor/launch-settings",
        "/rpc/cloud/repositories",
        "/rpc/cloud/runs",
        "/rpc/cloud/vm",
        "/git/",
        "/rpc/quiesce",
        "/rpc/resume",
    ];

    /// The one host filesystem route a phone may call: listing a folder to
    /// pick a project. Reading or writing arbitrary host paths, the server's
    /// working directory and workspace roots outside a project stay refused.
    const FILESYSTEM_ALLOWED: (&str, &str) = ("GET", "/rpc/filesystem/directory");

    #[test]
    fn only_the_directory_listing_is_listed_under_filesystem() {
        let listed: Vec<(String, &str)> = ALLOWLIST
            .iter()
            .filter(|entry| entry.template.starts_with("/rpc/filesystem"))
            .map(|entry| (entry.method.to_string(), entry.template))
            .collect();
        assert_eq!(
            listed,
            vec![(FILESYSTEM_ALLOWED.0.to_string(), FILESYSTEM_ALLOWED.1)]
        );
    }

    #[test]
    fn execution_targets_only_expose_the_host_list_and_session_location() {
        let hosts: Vec<_> = ALLOWLIST
            .iter()
            .filter(|entry| entry.template.starts_with("/rpc/remote-hosts"))
            .map(|entry| (&entry.method, entry.template, entry.surface))
            .collect();
        assert_eq!(hosts, [(&GET, "/rpc/remote-hosts", Composer)]);
        assert_eq!(
            entry(&GET, "/rpc/cloud/sessions/:task_id").unwrap().surface,
            Conversation
        );
    }

    #[test]
    fn cloud_routes_cover_sign_in_location_and_waiting_result() {
        let listed: Vec<String> = ALLOWLIST
            .iter()
            .filter(|entry| entry.template.starts_with("/rpc/cloud"))
            .map(|entry| format!("{} {}", entry.method, entry.template))
            .collect();
        assert_eq!(
            listed,
            [
                "GET /rpc/cloud/sessions/:task_id",
                "GET /rpc/cloud/sessions/:task_id/waiting-result",
                "POST /rpc/cloud/sessions/:task_id/waiting-result/resolution",
                "GET /rpc/cloud/status",
                "POST /rpc/cloud/login",
                "POST /rpc/cloud/cancel",
                "POST /rpc/cloud/logout",
            ]
        );
    }

    #[test]
    fn pi_credentials_and_other_host_paths_are_refused() {
        for (method, template) in [
            (Method::GET, "/rpc/executor/pi/credentials"),
            (Method::PUT, "/rpc/executor/pi/api-key"),
            (Method::DELETE, "/rpc/executor/pi/api-key"),
            (Method::GET, "/rpc/executor/launch-settings"),
            (Method::PUT, "/rpc/executor/launch-settings"),
            (Method::POST, "/rpc/cloud/repositories/:id/start"),
            (Method::GET, "/rpc/cloud/runs/:id/snapshot"),
            (Method::POST, "/rpc/cloud/runs/:id/result"),
            (Method::GET, "/rpc/cloud/runs/:id/diff"),
            (Method::POST, "/rpc/cloud/sessions/:task_id/location"),
            (Method::GET, "/rpc/cloud/sessions/:task_id/agent-session"),
            (Method::PUT, "/rpc/cloud/sessions/:task_id/agent-session"),
            (Method::GET, "/git/:session/info/refs"),
            (Method::POST, "/git/:session/git-receive-pack"),
            (Method::PUT, "/git/:session/lfs/:oid"),
            (Method::GET, "/rpc/filesystem/cwd"),
            (Method::GET, "/rpc/filesystem/workspace-entries"),
            (Method::GET, "/rpc/filesystem/workspace-file"),
            (Method::PUT, "/rpc/filesystem/workspace-file"),
            (Method::GET, "/rpc/filesystem/workspace-binary-file"),
            (Method::POST, "/rpc/projects/:project_id/reveal-in-finder"),
            (Method::POST, "/rpc/automations"),
            (Method::DELETE, "/rpc/automations/:id"),
        ] {
            assert!(!permits(&method, template), "{method} {template}");
        }
    }

    /// Path suffixes no listed template may end with: host-only actions.
    const NEVER_ALLOWED_SUFFIXES: &[&str] = &["/reveal-in-finder", "/absolute-path", "/git/init"];

    /// The phone builds its router calls only from `mobile_link::routes`;
    /// every one must be callable, or the phone would call an endpoint the
    /// desktop refuses.
    #[test]
    fn every_route_the_phone_calls_is_listed() {
        use mobile_link::routes::{ALL, ALL_SCOPED};
        let scoped = ALL_SCOPED
            .iter()
            .flat_map(|route| [route.project, route.run]);
        for route in ALL.iter().copied().chain(scoped) {
            let method = Method::from_bytes(route.method.as_str().as_bytes()).unwrap();
            assert!(
                permits(&method, route.template),
                "{method} {} is called by the phone but not listed",
                route.template
            );
        }
    }

    /// What a leaked pairing could do is bounded by the scopes granted with
    /// it: publishing a branch, landing work on the target branch, and
    /// answering an agent's approval each need their own.
    #[test]
    fn publishing_landing_and_approving_need_their_scope() {
        let needs = |method: Method, template: &str| entry(&method, template).unwrap().scope;
        for template in [
            "/rpc/projects/:project_id/git/push",
            "/rpc/task-runs/:id/git/push",
        ] {
            assert_eq!(
                needs(Method::POST, template),
                Some(Scope::Push),
                "{template}"
            );
        }
        for template in [
            "/v1/sessions/:session/merge",
            "/v1/sessions/:session/rebase",
            "/rpc/task-runs/:id/merge",
            "/rpc/task-runs/:id/rebase",
            "/rpc/tasks/:id/merge",
            "/rpc/tasks/:id/rebase",
        ] {
            assert_eq!(
                needs(Method::POST, template),
                Some(Scope::Integrate),
                "{template}"
            );
        }
        for template in [
            "/v1/approvals/:approval/respond",
            "/rpc/approvals/:id/respond",
        ] {
            assert_eq!(
                needs(Method::POST, template),
                Some(Scope::Approve),
                "{template}"
            );
        }
        let scoped: Vec<_> = ALLOWLIST
            .iter()
            .filter(|entry| entry.scope.is_some())
            .collect();
        assert_eq!(scoped.len(), 10, "only those");
        assert_eq!(needs(Method::POST, "/rpc/task-runs/:id/git/pull"), None);
        assert_eq!(
            needs(Method::POST, "/rpc/task-runs/:id/conflicts/abort"),
            None
        );
    }

    #[test]
    fn entries_are_unique() {
        let mut seen = HashSet::new();
        for entry in ALLOWLIST {
            assert!(
                seen.insert((entry.method.clone(), entry.template)),
                "{} {} listed twice",
                entry.method,
                entry.template
            );
        }
    }

    #[test]
    fn admin_dev_and_host_only_endpoints_are_never_listed() {
        for entry in ALLOWLIST {
            for prefix in NEVER_ALLOWED_PREFIXES {
                assert!(
                    !entry.template.starts_with(prefix),
                    "{} {} must not be callable from a phone",
                    entry.method,
                    entry.template
                );
            }
            for suffix in NEVER_ALLOWED_SUFFIXES {
                assert!(
                    !entry.template.ends_with(suffix),
                    "{} {} is a host-only action",
                    entry.method,
                    entry.template
                );
            }
        }
    }

    #[test]
    fn the_operator_api_is_listed_except_project_registration() {
        use axum::http::Method;
        use server_contract::operator::routes::{
            APPROVAL, APPROVALS, APPROVAL_RESPOND, PROJECT, PROJECTS, PROJECT_ENSURE, SESSION,
            SESSIONS, SESSION_CANCEL, SESSION_CREATE, SESSION_DELEGATE, SESSION_DIFF,
            SESSION_ENTRIES, SESSION_FORK, SESSION_MERGE, SESSION_REBASE, SESSION_REFS,
            SESSION_SEND, SESSION_TRANSCRIPT, SESSION_UNQUEUE, SESSION_UPDATE, SESSION_WAIT,
            STATUS,
        };
        let operator: Vec<(&str, &str)> = vec![
            (STATUS.method.as_str(), STATUS.template),
            (PROJECTS.method.as_str(), PROJECTS.template),
            (PROJECT.method.as_str(), PROJECT.template),
            (SESSIONS.method.as_str(), SESSIONS.template),
            (SESSION_CREATE.method.as_str(), SESSION_CREATE.template),
            (SESSION.method.as_str(), SESSION.template),
            (SESSION_UPDATE.method.as_str(), SESSION_UPDATE.template),
            (SESSION_DELEGATE.method.as_str(), SESSION_DELEGATE.template),
            (SESSION_FORK.method.as_str(), SESSION_FORK.template),
            (SESSION_SEND.method.as_str(), SESSION_SEND.template),
            (SESSION_WAIT.method.as_str(), SESSION_WAIT.template),
            (SESSION_ENTRIES.method.as_str(), SESSION_ENTRIES.template),
            (
                SESSION_TRANSCRIPT.method.as_str(),
                SESSION_TRANSCRIPT.template,
            ),
            (SESSION_CANCEL.method.as_str(), SESSION_CANCEL.template),
            (SESSION_UNQUEUE.method.as_str(), SESSION_UNQUEUE.template),
            (SESSION_REFS.method.as_str(), SESSION_REFS.template),
            (SESSION_DIFF.method.as_str(), SESSION_DIFF.template),
            (SESSION_MERGE.method.as_str(), SESSION_MERGE.template),
            (SESSION_REBASE.method.as_str(), SESSION_REBASE.template),
            (APPROVALS.method.as_str(), APPROVALS.template),
            (APPROVAL.method.as_str(), APPROVAL.template),
            (APPROVAL_RESPOND.method.as_str(), APPROVAL_RESPOND.template),
        ];
        for (method, template) in operator {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert!(permits(&method, template), "{method} {template}");
        }
        assert!(!permits(
            &Method::from_bytes(PROJECT_ENSURE.method.as_str().as_bytes()).unwrap(),
            PROJECT_ENSURE.template
        ));
    }

    /// The desktop's own calls behind each phone screen, by the desktop
    /// source that makes them. Every one must be callable from the phone.
    /// Listed independently of `ALLOWLIST` so dropping an entry there fails
    /// here.
    const DESKTOP_CALLS_THE_PHONE_NEEDS: &[(&str, &str, &str)] = &[
        // tasks/task-api.ts
        ("GET", "/rpc/projects", "tasks/task-api.ts"),
        ("GET", "/rpc/projects/:project_id", "tasks/task-api.ts"),
        ("POST", "/rpc/projects/general", "tasks/task-api.ts"),
        (
            "POST",
            "/rpc/projects/:project_id/badge-color",
            "tasks/task-api.ts",
        ),
        ("PATCH", "/rpc/tasks/:id/status", "tasks/task-api.ts"),
        ("PATCH", "/rpc/tasks/:id/title", "tasks/task-api.ts"),
        ("POST", "/rpc/tasks/:id/cancel", "tasks/task-api.ts"),
        ("GET", "/rpc/tasks/:id/delete-plan", "tasks/task-api.ts"),
        ("DELETE", "/rpc/tasks/:id", "tasks/task-api.ts"),
        ("GET", "/rpc/tasks/:id/last-message", "tasks/task-api.ts"),
        ("GET", "/rpc/tasks/:id/exchanges", "tasks/task-api.ts"),
        (
            "GET",
            "/rpc/tasks/:id/exchanges/:session_id",
            "tasks/task-api.ts",
        ),
        (
            "GET",
            "/rpc/tasks/:id/pending-question",
            "tasks/task-api.ts",
        ),
        // session/utils/task-message-api.ts
        (
            "POST",
            "/rpc/tasks/:id/messages",
            "session/utils/task-message-api.ts",
        ),
        (
            "POST",
            "/rpc/tasks/:id/queue",
            "session/utils/task-message-api.ts",
        ),
        (
            "PUT",
            "/rpc/tasks/:id/queue",
            "session/utils/task-message-api.ts",
        ),
        (
            "PATCH",
            "/rpc/tasks/:id/queue/:item_id",
            "session/utils/task-message-api.ts",
        ),
        (
            "DELETE",
            "/rpc/tasks/:id/queue/:item_id",
            "session/utils/task-message-api.ts",
        ),
        (
            "POST",
            "/rpc/tasks/:id/queue/:item_id/send",
            "session/utils/task-message-api.ts",
        ),
        (
            "POST",
            "/rpc/task-runs/:id/cancel",
            "session/utils/task-message-api.ts",
        ),
        // lib/fork-client.ts
        ("POST", "/rpc/tasks/:id/fork", "lib/fork-client.ts"),
        ("POST", "/rpc/task-runs/:id/fork", "lib/fork-client.ts"),
        // session/components/conversation-fork-origin.tsx, refs
        (
            "GET",
            "/rpc/tasks/:id/runs",
            "session/components/conversation-fork-origin.tsx",
        ),
        ("GET", "/rpc/tasks/:id/turns", "older turns of a session"),
        ("GET", "/rpc/tasks/:id/context-refs", "session refs"),
        ("GET", "/rpc/tasks/:id/referenced-by", "session refs"),
        (
            "POST",
            "/rpc/tasks/:id/probe-paths",
            "lib/project-client.ts",
        ),
        // approvals
        (
            "POST",
            "/rpc/approvals/:id/respond",
            "session/components/mcp-tool-approval.tsx",
        ),
        // lib/image-client.ts
        ("POST", "/rpc/images/upload", "lib/image-client.ts"),
        (
            "POST",
            "/rpc/tasks/:id/images/upload",
            "lib/image-client.ts",
        ),
        (
            "POST",
            "/rpc/task-runs/:id/images/upload",
            "lib/image-client.ts",
        ),
        ("GET", "/rpc/images/:id/file", "lib/image-client.ts"),
        ("GET", "/rpc/images/metadata", "lib/image-client.ts"),
        ("DELETE", "/rpc/images/:id", "lib/image-client.ts"),
        // composer pickers
        ("GET", "/rpc/skills", "composer / skills"),
        ("GET", "/rpc/executor/profile", "settings/executor profile"),
        ("GET", "/rpc/executor/pi/models", "runtime picker"),
        ("GET", "/rpc/executor/antigravity/models", "runtime picker"),
        // lib/project-client.ts: Files, Search, editor, gallery
        (
            "GET",
            "/rpc/projects/:project_id/entries",
            "lib/project-client.ts",
        ),
        (
            "GET",
            "/rpc/projects/:project_id/file",
            "lib/project-client.ts",
        ),
        (
            "PUT",
            "/rpc/projects/:project_id/file",
            "lib/project-client.ts",
        ),
        (
            "GET",
            "/rpc/projects/:project_id/search",
            "lib/project-client.ts",
        ),
        (
            "GET",
            "/rpc/projects/:project_id/resolve-file",
            "lib/project-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/probe-paths",
            "lib/project-client.ts",
        ),
        (
            "GET",
            "/rpc/projects/:project_id/media",
            "lib/project-client.ts",
        ),
        ("GET", "/rpc/projects/:project_id/tree", "directory map"),
        ("GET", "/rpc/task-runs/:id/entries", "lib/project-client.ts"),
        ("GET", "/rpc/task-runs/:id/file", "lib/project-client.ts"),
        ("PUT", "/rpc/task-runs/:id/file", "lib/project-client.ts"),
        (
            "GET",
            "/rpc/task-runs/:id/resolve-file",
            "lib/project-client.ts",
        ),
        ("GET", "/rpc/task-runs/:id/media", "lib/project-client.ts"),
        // cbase/cbase-client.ts
        (
            "POST",
            "/rpc/projects/:project_id/cbase/query",
            "cbase/cbase-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/cbase/persist",
            "cbase/cbase-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/cbase/set-property",
            "cbase/cbase-client.ts",
        ),
        // lib/git-client.ts (both scopes)
        (
            "GET",
            "/rpc/projects/:project_id/git/status",
            "lib/git-client.ts",
        ),
        (
            "GET",
            "/rpc/projects/:project_id/git/diff",
            "lib/git-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/git/commit",
            "lib/git-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/git/push",
            "lib/git-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/git/pull",
            "lib/git-client.ts",
        ),
        ("GET", "/rpc/task-runs/:id/git/status", "lib/git-client.ts"),
        ("GET", "/rpc/task-runs/:id/git/diff", "lib/git-client.ts"),
        ("POST", "/rpc/task-runs/:id/git/commit", "lib/git-client.ts"),
        // hooks/use-merge-run.ts, hooks/use-rebase.ts, branch status
        ("POST", "/rpc/task-runs/:id/merge", "hooks/use-merge-run.ts"),
        ("POST", "/rpc/task-runs/:id/rebase", "hooks/use-rebase.ts"),
        (
            "POST",
            "/rpc/task-runs/:id/conflicts/abort",
            "conflict notice",
        ),
        (
            "GET",
            "/rpc/task-runs/:id/branch-status",
            "run-status-pill.tsx",
        ),
        // settings
        ("GET", "/rpc/preferences", "settings"),
        ("PUT", "/rpc/preferences", "settings"),
        ("GET", "/rpc/preferences/merge", "settings"),
        ("PUT", "/rpc/preferences/merge", "settings"),
        ("GET", "/rpc/preferences/editor", "settings"),
        ("PUT", "/rpc/preferences/editor", "settings"),
        (
            "GET",
            "/rpc/preferences/appearance",
            "lib/preferences-client.ts (accent)",
        ),
        (
            "PUT",
            "/rpc/preferences/appearance",
            "lib/preferences-client.ts (accent)",
        ),
        ("GET", "/rpc/mcp-config", "lib/mcp-config-client.ts"),
        ("PUT", "/rpc/mcp-config", "lib/mcp-config-client.ts"),
        ("GET", "/rpc/executor/mcp-status", "lib/executor-client.ts"),
        ("GET", "/rpc/cloud/status", "lib/cloud-access-store.ts"),
        ("POST", "/rpc/cloud/login", "lib/cloud-access-store.ts"),
        ("POST", "/rpc/cloud/cancel", "lib/cloud-access-store.ts"),
        ("POST", "/rpc/cloud/logout", "lib/cloud-access-store.ts"),
        // Phone-only: the question tool half of the desktop's launch settings.
        ("GET", "/rpc/executor/question-tool", "settings/agents"),
        ("PUT", "/rpc/executor/question-tool", "settings/agents"),
        // shared UI state: pins, read marks, order, open tabs, recent folders
        ("GET", "/rpc/ui-state", "lib/ui-state-client.ts"),
        ("PUT", "/rpc/ui-state", "lib/ui-state-client.ts"),
        // opening a folder as a project
        (
            "GET",
            "/rpc/filesystem/directory",
            "lib/filesystem-client.ts",
        ),
        ("POST", "/rpc/projects/ensure", "tasks/task-api.ts"),
        // Files panel: new folder, rename or move, duplicate, delete
        (
            "POST",
            "/rpc/projects/:project_id/directory",
            "lib/project-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/rename",
            "lib/project-client.ts",
        ),
        (
            "POST",
            "/rpc/projects/:project_id/copy",
            "lib/project-client.ts",
        ),
        (
            "DELETE",
            "/rpc/projects/:project_id/file",
            "lib/project-client.ts",
        ),
        // system
        ("GET", "/rpc/cli-status", "cli status dropdown"),
        ("GET", "/rpc/flags/registry", "feature flags"),
    ];

    #[test]
    fn every_desktop_call_behind_a_phone_screen_is_listed() {
        for (method, template, source) in DESKTOP_CALLS_THE_PHONE_NEEDS {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert!(
                permits(&method, template),
                "{method} {template} (called from {source}) is missing from the device allowlist"
            );
        }
    }

    /// Streams the desktop opens as WebSockets behind phone screens. Devices
    /// reach them with `subscribe`, never with `request`.
    const DESKTOP_STREAMS_THE_PHONE_NEEDS: &[(&str, &str)] = &[
        ("/streams/tasks", "sidebar"),
        (
            "/streams/tasks/:task_id/runs",
            "session/hooks/use-task-runs-stream.ts",
        ),
        (
            "/streams/tasks/:task_id/sessions",
            "session/hooks/use-task-sessions-stream.ts",
        ),
        ("/streams/tasks/:task_id/queue", "session queue"),
        (
            "/streams/task-runs/:id/logs",
            "session/hooks/use-task-log-stream.ts",
        ),
        ("/streams/task-runs/:id/repo-events", "repo events"),
        ("/streams/projects/:project_id/repo-events", "repo events"),
        (
            "/rpc/task-runs/:id/diff",
            "session/hooks/use-diff-stream.ts",
        ),
        // Phone-only: the session list window (architecture doc §27).
        ("/streams/session-list", "phone session list"),
    ];

    #[test]
    fn every_desktop_stream_behind_a_phone_screen_is_subscribable() {
        use crate::routes::stream_sources::STREAM_TEMPLATES;
        for (template, source) in DESKTOP_STREAMS_THE_PHONE_NEEDS {
            assert!(
                STREAM_TEMPLATES
                    .iter()
                    .any(|listed| listed.split('?').next() == Some(*template)),
                "{template} (opened by {source}) is not subscribable"
            );
            assert!(
                !ALLOWLIST.iter().any(|entry| entry.template == *template),
                "{template} is a WebSocket; listing it for request would only fail the upgrade"
            );
        }
    }

    #[test]
    fn every_surface_has_endpoints() {
        let surfaces: HashSet<Surface> = ALLOWLIST.iter().map(|entry| entry.surface).collect();
        for surface in [
            Sessions,
            Conversation,
            Composer,
            Approvals,
            Files,
            SourceControl,
            Editor,
            Gallery,
            Settings,
            System,
        ] {
            assert!(surfaces.contains(&surface), "{surface:?}");
        }
    }
}
