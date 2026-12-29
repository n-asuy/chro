//! Every desktop router endpoint the phone calls through the `request` RPC,
//! as `(method, template)` spelled exactly as the router mounts it.
//!
//! The phone builds its paths only from these constants, and the desktop's
//! tests check that every one of them is on the device allowlist and names a
//! mounted route, so the phone cannot call an endpoint the desktop refuses or
//! no longer serves. Bodies are the `server-contract` request types.
//!
//! `/v1` calls use the operator API's own typed routes
//! (`server_contract::operator::routes`).

/// The HTTP methods of router calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// One router endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceRoute {
    pub method: HttpMethod,
    /// Path with `:name` segments and at most one trailing `*name` wildcard.
    pub template: &'static str,
}

impl DeviceRoute {
    const fn new(method: HttpMethod, template: &'static str) -> Self {
        Self { method, template }
    }

    /// The path with each `:name` segment replaced, in order, by one of
    /// `params` percent-encoded as a single segment. A trailing `*name`
    /// takes the rest of `params` as further segments.
    ///
    /// Panics when the params do not fit the template; that is a programming
    /// error, not an input error.
    pub fn path(&self, params: &[&str]) -> String {
        let mut params = params.iter();
        let mut out = String::new();
        for segment in self.template.split('/').skip(1) {
            if segment.starts_with(':') {
                let value = params
                    .next()
                    .unwrap_or_else(|| panic!("missing {segment} for {}", self.template));
                out.push('/');
                out.push_str(&encode_segment(value));
            } else if segment.starts_with('*') {
                for value in params.by_ref() {
                    out.push('/');
                    out.push_str(&encode_segment(value));
                }
            } else {
                out.push('/');
                out.push_str(segment);
            }
        }
        assert!(
            params.next().is_none(),
            "too many params for {}",
            self.template
        );
        out
    }
}

/// One endpoint served for a project's main checkout and for a run's
/// worktree (`/rpc/projects/:project_id/...` and `/rpc/task-runs/:id/...`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scoped {
    pub project: DeviceRoute,
    pub run: DeviceRoute,
}

/// Percent-encodes everything outside RFC 3986's path characters, plus `/`;
/// `:` and `@` stay literal as the router expects.
pub fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            );
        if allowed {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

use HttpMethod::{Delete, Get, Patch, Post, Put};

macro_rules! routes {
    ($($(#[$doc:meta])* $name:ident = $method:ident $template:literal;)*) => {
        $($(#[$doc])* pub const $name: DeviceRoute = DeviceRoute::new($method, $template);)*
        /// Every route above, for the desktop's allowlist test.
        pub const ALL: &[DeviceRoute] = &[$($name),*];
    };
}

macro_rules! scoped {
    ($($(#[$doc:meta])* $name:ident = $method:ident $tail:literal;)*) => {
        $($(#[$doc])* pub const $name: Scoped = Scoped {
            project: DeviceRoute::new($method, concat!("/rpc/projects/:project_id", $tail)),
            run: DeviceRoute::new($method, concat!("/rpc/task-runs/:id", $tail)),
        };)*
        /// Every scoped route above, for the desktop's allowlist test.
        pub const ALL_SCOPED: &[Scoped] = &[$($name),*];
    };
}

routes! {
    // Projects and the session list.
    PROJECTS = Get "/rpc/projects";
    PROJECT = Get "/rpc/projects/:project_id";
    PROJECT_GENERAL = Post "/rpc/projects/general";
    PROJECT_ENSURE = Post "/rpc/projects/ensure";
    PROJECT_BADGE_COLOR = Post "/rpc/projects/:project_id/badge-color";
    PROJECT_SEARCH = Get "/rpc/projects/:project_id/search";
    PROJECT_BRANCHES = Get "/rpc/projects/:project_id/git/branches";
    /// Listing a host folder to open it as a project.
    DIRECTORY = Get "/rpc/filesystem/directory";
    SESSION_LIST = Get "/rpc/session-list";
    // Files panel actions, on the project's checkout.
    PROJECT_FILE_CREATE = Put "/rpc/projects/:project_id/file";
    PROJECT_FILE_DELETE = Delete "/rpc/projects/:project_id/file";
    PROJECT_DIRECTORY_CREATE = Post "/rpc/projects/:project_id/directory";
    PROJECT_RENAME = Post "/rpc/projects/:project_id/rename";
    PROJECT_COPY = Post "/rpc/projects/:project_id/copy";
    // A session.
    TASK_DELETE = Delete "/rpc/tasks/:id";
    TASK_CANCEL = Post "/rpc/tasks/:id/cancel";
    TASK_STATUS = Patch "/rpc/tasks/:id/status";
    TASK_DELETE_PLAN = Get "/rpc/tasks/:id/delete-plan";
    TASK_FORK = Post "/rpc/tasks/:id/fork";
    TASK_RUNS = Get "/rpc/tasks/:id/runs";
    TASK_TURNS = Get "/rpc/tasks/:id/turns";
    TASK_CONTEXT_REFS = Get "/rpc/tasks/:id/context-refs";
    TASK_REFERENCED_BY = Get "/rpc/tasks/:id/referenced-by";
    TASK_REPLY_IMAGE = Get "/rpc/tasks/:id/reply-image";
    TASK_PROBE_PATHS = Post "/rpc/tasks/:id/probe-paths";
    TASK_MESSAGES = Post "/rpc/tasks/:id/messages";
    TASK_QUEUE_ADD = Post "/rpc/tasks/:id/queue";
    TASK_QUEUE_REPLACE = Put "/rpc/tasks/:id/queue";
    TASK_QUEUE_ITEM_UPDATE = Patch "/rpc/tasks/:id/queue/:item_id";
    TASK_QUEUE_ITEM_DELETE = Delete "/rpc/tasks/:id/queue/:item_id";
    TASK_QUEUE_ITEM_SEND = Post "/rpc/tasks/:id/queue/:item_id/send";
    // A run.
    RUN_FORK = Post "/rpc/task-runs/:id/fork";
    RUN_BRANCH_STATUS = Get "/rpc/task-runs/:id/branch-status";
    RUN_REBASE = Post "/rpc/task-runs/:id/rebase";
    RUN_MERGE = Post "/rpc/task-runs/:id/merge";
    RUN_CONFLICTS_ABORT = Post "/rpc/task-runs/:id/conflicts/abort";
    // Images.
    IMAGES_UPLOAD = Post "/rpc/images/upload";
    IMAGES_METADATA = Get "/rpc/images/metadata";
    /// An uploaded image's bytes, by the id its metadata names.
    IMAGE_FILE = Get "/rpc/images/:id/file";
    // Cloud sign-in and a session's waiting cloud result.
    CLOUD_STATUS = Get "/rpc/cloud/status";
    CLOUD_LOGIN = Post "/rpc/cloud/login";
    CLOUD_CANCEL = Post "/rpc/cloud/cancel";
    CLOUD_LOGOUT = Post "/rpc/cloud/logout";
    CLOUD_WAITING_RESULT = Get "/rpc/cloud/sessions/:task_id/waiting-result";
    CLOUD_WAITING_RESULT_RESOLUTION = Post "/rpc/cloud/sessions/:task_id/waiting-result/resolution";
    // Agents.
    SKILLS = Get "/rpc/skills";
    SKILL_DOCUMENT = Get "/rpc/projects/:project_id/skill";
    SKILLS_READABLE = Get "/rpc/projects/:project_id/skills/readable";
    EXECUTOR_PROFILE = Get "/rpc/executor/profile";
    EXECUTOR_PROFILE_UPDATE = Put "/rpc/executor/profile";
    EXECUTOR_MODELS = Get "/rpc/executor/models";
    EXECUTOR_PI_MODELS = Get "/rpc/executor/pi/models";
    EXECUTOR_ANTIGRAVITY_MODELS = Get "/rpc/executor/antigravity/models";
    EXECUTOR_INSTALL_STATUS = Get "/rpc/executor/install-status";
    EXECUTOR_QUESTION_TOOL = Get "/rpc/executor/question-tool";
    EXECUTOR_QUESTION_TOOL_UPDATE = Put "/rpc/executor/question-tool";
    EXECUTOR_MCP_STATUS = Get "/rpc/executor/mcp-status";
    MCP_CONFIG = Get "/rpc/mcp-config";
    MCP_CONFIG_UPDATE = Put "/rpc/mcp-config";
    // Shared settings.
    PREFERENCES = Get "/rpc/preferences";
    PREFERENCES_UPDATE = Put "/rpc/preferences";
    PREFERENCES_MERGE = Get "/rpc/preferences/merge";
    PREFERENCES_MERGE_UPDATE = Put "/rpc/preferences/merge";
    PREFERENCES_EDITOR = Get "/rpc/preferences/editor";
    PREFERENCES_EDITOR_UPDATE = Put "/rpc/preferences/editor";
    PREFERENCES_APPEARANCE = Get "/rpc/preferences/appearance";
    PREFERENCES_APPEARANCE_UPDATE = Put "/rpc/preferences/appearance";
    UI_STATE = Get "/rpc/ui-state";
    UI_STATE_UPDATE = Put "/rpc/ui-state";
    // Automations.
    AUTOMATIONS = Get "/rpc/automations";
    AUTOMATION = Get "/rpc/automations/:id";
    AUTOMATION_UPDATE = Patch "/rpc/automations/:id";
    AUTOMATION_RUN = Post "/rpc/automations/:id/run";
    AUTOMATION_READ = Post "/rpc/automations/:id/read";
    // System.
    SCREEN_FRAME = Get "/rpc/screen-frame";
    LOCALHOST_PREVIEW = Get "/rpc/localhost-preview";
    LOCALHOST_PREVIEW_ACTION = Post "/rpc/localhost-preview";
    CLI_STATUS = Get "/rpc/cli-status";
    FLAGS_REGISTRY = Get "/rpc/flags/registry";
}

scoped! {
    ENTRIES = Get "/entries";
    FILE = Get "/file";
    FILE_WRITE = Put "/file";
    BINARY_FILE = Get "/binary-file";
    /// A file of the checkout as the HTML preview's frame loads it.
    ASSET = Get "/asset/*relative_path";
    RESOLVE_FILE = Get "/resolve-file";
    PROBE_PATHS = Post "/probe-paths";
    MEDIA = Get "/media";
    GIT_STATUS = Get "/git/status";
    GIT_DIFF = Get "/git/diff";
    GIT_STAGE = Post "/git/stage";
    GIT_UNSTAGE = Post "/git/unstage";
    GIT_COMMIT = Post "/git/commit";
    GIT_PUSH = Post "/git/push";
    GIT_PULL = Post "/git/pull";
    GIT_DISCARD = Post "/git/discard";
    GIT_DISCARD_FILES = Post "/git/discard-files";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_fill_their_segments_percent_encoded() {
        assert_eq!(PROJECTS.path(&[]), "/rpc/projects");
        assert_eq!(
            TASK_QUEUE_ITEM_SEND.path(&["s 1", "q/2"]),
            "/rpc/tasks/s%201/queue/q%2F2/send"
        );
        assert_eq!(
            ASSET.project.path(&["p", "site", "My Page.html"]),
            "/rpc/projects/p/asset/site/My%20Page.html"
        );
        assert_eq!(ASSET.run.path(&["r"]), "/rpc/task-runs/r/asset");
        assert_eq!(
            TASK_TURNS.path(&["path:x@y?#"]),
            "/rpc/tasks/path:x@y%3F%23/turns"
        );
    }

    #[test]
    #[should_panic(expected = "missing")]
    fn a_missing_param_is_a_programming_error() {
        TASK_RUNS.path(&[]);
    }

    #[test]
    #[should_panic(expected = "too many")]
    fn an_extra_param_is_a_programming_error() {
        PROJECTS.path(&["x"]);
    }

    #[test]
    fn scoped_routes_pair_the_project_and_run_checkouts() {
        assert_eq!(
            FILE_WRITE.project.template,
            "/rpc/projects/:project_id/file"
        );
        assert_eq!(FILE_WRITE.run.template, "/rpc/task-runs/:id/file");
        assert_eq!(FILE_WRITE.run.method, HttpMethod::Put);
        assert!(ALL.contains(&PROJECTS) && ALL_SCOPED.contains(&GIT_PUSH));
    }
}
