//! Request scopes, URL construction and transport-neutral HTTP payloads.
use anyhow::{Context, Result};
use server_contract::{paths, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHttpBody {
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

impl RawHttpBody {
    pub fn json(value: &serde_json::Value) -> Result<Self> {
        Ok(Self {
            content_type: Some("application/json".into()),
            bytes: serde_json::to_vec(value).context("encode raw JSON request")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

/// Repository identity carried with every Git request. Project scope always
/// targets the canonical checkout; run scope always targets that run's
/// worktree. Keeping the ids in distinct variants prevents a selected session
/// from accidentally mutating the project checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitScope {
    Project(ProjectId),
    Run(server_contract::RunId),
}

/// Filesystem resource scope. Project scope targets the canonical checkout;
/// run scope targets that run's resolved worktree. Mutating APIs deliberately
/// accept `ProjectId` instead so a read-only run tree cannot be edited by
/// accidentally forwarding its scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceScope {
    Project(ProjectId),
    Run(server_contract::RunId),
}

/// Where a conversation's path-shaped references resolve from.
///
/// Keyed by task rather than by run: every run of a task shares its worktree,
/// so starting a follow-up must not invalidate what the conversation already
/// resolved. A run is still what *opens* a resolved target, which reads
/// through that run's file service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathProbeScope {
    Project(ProjectId),
    Task(server_contract::TaskId),
}

impl PathProbeScope {
    pub fn probe_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_probe_paths(project_id),
            Self::Task(task_id) => paths::task_probe_paths(task_id),
        }
    }
}

impl WorkspaceScope {
    pub fn entries_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_entries(project_id),
            Self::Run(run_id) => paths::run_entries(run_id),
        }
    }

    pub fn file_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_file(project_id),
            Self::Run(run_id) => paths::run_file(run_id),
        }
    }

    pub fn media_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_media(project_id),
            Self::Run(run_id) => paths::run_media(run_id),
        }
    }
}

impl GitScope {
    pub fn path(self, operation: &str) -> String {
        match self {
            Self::Project(project_id) => paths::project_git(project_id, operation),
            Self::Run(run_id) => paths::run_git(run_id, operation),
        }
    }

    pub fn repo_events_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_repo_events_stream(project_id),
            Self::Run(run_id) => paths::run_repo_events_stream(run_id),
        }
    }

    pub fn binary_file_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_binary_file(project_id),
            Self::Run(run_id) => paths::run_binary_file(run_id),
        }
    }

    pub fn asset_path(self) -> String {
        match self {
            Self::Project(project_id) => paths::project_asset(project_id),
            Self::Run(run_id) => paths::run_asset(run_id),
        }
    }
}

/// Which hosts `GET /rpc/remote-hosts` lists: the registered hosts with
/// their probed status, or the unregistered aliases of the local
/// `~/.ssh/config`. Listing the aliases reads local files only; it never
/// connects to a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteHostSource {
    Registered,
    SshConfig,
}

impl RemoteHostSource {
    pub fn list_path(self) -> String {
        match self {
            Self::Registered => paths::REMOTE_HOSTS.to_owned(),
            Self::SshConfig => format!("{}?source=ssh_config", paths::REMOTE_HOSTS),
        }
    }
}

/// Direct loopback URL for binary content in an exact checkout/worktree.
/// Building it through `Url::query_pairs_mut` preserves the original
/// `relative_path` query contract for spaces, Unicode, `#`, `?`, and `&`.
pub fn scoped_binary_file_url(
    base_url: &str,
    scope: GitScope,
    relative_path: &str,
) -> Result<String> {
    let mut url = url::Url::parse(&format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        scope.binary_file_path()
    ))
    .context("parse binary file URL")?;
    url.query_pairs_mut()
        .append_pair("relative_path", relative_path);
    Ok(url.into())
}

/// Loopback URL for the binary content of a file the server resolved to a
/// host-absolute path. The containing directory becomes the workspace root and
/// the file name its relative path; both separators split, so a Windows path
/// names the same file.
pub fn workspace_binary_file_url(base_url: &str, absolute_path: &str) -> Result<String> {
    let separator = absolute_path
        .rfind(['/', '\\'])
        .with_context(|| format!("{absolute_path:?} is not an absolute path"))?;
    let directory = match &absolute_path[..separator] {
        "" => "/",
        directory => directory,
    };
    let mut url = url::Url::parse(&format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        paths::workspace_binary_file()
    ))
    .context("parse workspace binary file URL")?;
    url.query_pairs_mut()
        .append_pair("abs_path", directory)
        .append_pair("relative_path", &absolute_path[separator + 1..]);
    Ok(url.into())
}

/// Path-based URL for a workspace-relative preview. Explicit host paths use
/// bearer-only binary reads; they never invent a cookie-readable root.
pub fn scoped_asset_file_url(
    base_url: &str,
    scope: GitScope,
    relative_path: &str,
) -> Result<String> {
    if relative_path.starts_with('/') || std::path::Path::new(relative_path).is_absolute() {
        return scoped_binary_file_url(base_url, scope, relative_path);
    }
    let mut url = url::Url::parse(base_url).context("parse asset base URL")?;
    let base_path = scope.asset_path();
    let normalized_relative_path = relative_path.replace('\\', "/");
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("asset base URL cannot be a base"))?;
        segments.clear();
        segments.extend(base_path.trim_start_matches('/').split('/'));
        segments.extend(
            normalized_relative_path
                .split('/')
                .filter(|segment| !segment.is_empty()),
        );
    }
    Ok(url.into())
}

/// Editor navigation has the same containment rules as other asset navigation.
pub fn scoped_editor_asset_file_url(base_url: &str, scope: GitScope, path: &str) -> Result<String> {
    scoped_asset_file_url(base_url, scope, path)
}

/// Asset hierarchy rooted at an explicitly opened folder. The server verifies
/// registration independently; callers cannot turn a document directory into a root.
pub fn workspace_asset_file_url(base_url: &str, root: &str, absolute_path: &str) -> Result<String> {
    use base64::Engine as _;
    let root = std::path::Path::new(root);
    anyhow::ensure!(
        root.is_absolute() && root.parent().is_some(),
        "asset root must be an opened directory below the filesystem root"
    );
    let relative = std::path::Path::new(absolute_path)
        .strip_prefix(root)
        .context("asset must be within the opened root")?;
    anyhow::ensure!(
        !relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir)),
        "asset escapes the opened root"
    );
    let encoded =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(root.to_string_lossy().as_bytes());
    let mut url = url::Url::parse(base_url).context("parse asset base URL")?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("asset URL cannot be a base"))?;
        segments.clear();
        segments.extend(
            paths::workspace_asset(&encoded)
                .trim_start_matches('/')
                .split('/'),
        );
        segments.extend(
            relative
                .iter()
                .map(|part| part.to_string_lossy().into_owned()),
        );
    }
    Ok(url.into())
}

impl RawHttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).context("decode raw JSON response")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn query_value(url: &str, key: &str) -> Option<String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    #[test]
    fn remote_host_sources_name_the_list_route_and_its_ssh_config_query() {
        assert_eq!(
            RemoteHostSource::Registered.list_path(),
            "/rpc/remote-hosts"
        );
        assert_eq!(
            RemoteHostSource::SshConfig.list_path(),
            "/rpc/remote-hosts?source=ssh_config"
        );
    }

    #[test]
    fn workspace_binary_url_serves_a_resolved_file_from_its_directory() {
        let url =
            workspace_binary_file_url("http://127.0.0.1:4310/", "/tmp/shots/before.png").unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        assert_eq!(
            format!("{}{}", parsed.origin().ascii_serialization(), parsed.path()),
            "http://127.0.0.1:4310/rpc/filesystem/workspace-binary-file"
        );
        assert_eq!(query_value(&url, "abs_path").as_deref(), Some("/tmp/shots"));
        assert_eq!(
            query_value(&url, "relative_path").as_deref(),
            Some("before.png")
        );
    }

    #[test]
    fn workspace_binary_url_splits_windows_paths_and_keeps_the_root() {
        let windows =
            workspace_binary_file_url("http://127.0.0.1:4310", "C:\\Users\\alice\\shot.png")
                .unwrap();
        assert_eq!(
            query_value(&windows, "abs_path").as_deref(),
            Some("C:\\Users\\alice")
        );
        assert_eq!(
            query_value(&windows, "relative_path").as_deref(),
            Some("shot.png")
        );

        let rooted = workspace_binary_file_url("http://127.0.0.1:4310", "/shot.png").unwrap();
        assert_eq!(query_value(&rooted, "abs_path").as_deref(), Some("/"));
        assert!(workspace_binary_file_url("http://127.0.0.1:4310", "shot.png").is_err());
    }

    #[test]
    fn scoped_binary_url_keeps_scope_and_round_trips_reserved_path_characters() {
        let run_id = server_contract::RunId::from_uuid(Uuid::from_u128(1));
        let url = scoped_binary_file_url(
            "http://127.0.0.1:31337/",
            GitScope::Run(run_id),
            "screens/日本語 #1?a&b.png",
        )
        .unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        assert_eq!(
            parsed.path(),
            format!("/rpc/task-runs/{run_id}/binary-file")
        );
        assert_eq!(
            parsed
                .query_pairs()
                .find(|(key, _)| key == "relative_path")
                .map(|(_, value)| value.into_owned()),
            Some("screens/日本語 #1?a&b.png".into())
        );

        let project_id = server_contract::ProjectId::from_uuid(Uuid::from_u128(2));
        let project_url = scoped_binary_file_url(
            "http://127.0.0.1:31337",
            GitScope::Project(project_id),
            "image.png",
        )
        .unwrap();
        assert_eq!(
            url::Url::parse(&project_url).unwrap().path(),
            format!("/rpc/projects/{project_id}/binary-file")
        );
    }

    #[test]
    fn workspace_asset_url_uses_only_the_explicit_opened_root() {
        use base64::Engine as _;
        let base = std::path::Path::new(if cfg!(windows) {
            r"C:\protocol-url-test"
        } else {
            "/protocol-url-test"
        });
        let root = base.join("opened");
        let file = root.join("docs/note.md");
        let root_text = root.to_str().unwrap();
        let url =
            workspace_asset_file_url("http://localhost:31337", root_text, file.to_str().unwrap())
                .unwrap();
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(root_text);
        assert!(url.contains(&format!("/workspace-asset/{encoded}/docs/note.md")));
        let filesystem_root = root.ancestors().last().unwrap().to_str().unwrap();
        assert!(workspace_asset_file_url(
            "http://localhost",
            filesystem_root,
            file.to_str().unwrap()
        )
        .is_err());
        let outside = base.join("other/note.md");
        assert!(
            workspace_asset_file_url("http://localhost", root_text, outside.to_str().unwrap())
                .is_err()
        );
        let traversal = root.join("../escape.md");
        assert!(workspace_asset_file_url(
            "http://localhost",
            root_text,
            traversal.to_str().unwrap()
        )
        .is_err());
    }

    #[test]
    fn scoped_asset_url_keeps_external_paths_on_bearer_only_binary_reads() {
        let project_id = server_contract::ProjectId::from_uuid(Uuid::from_u128(2));
        let url = scoped_asset_file_url(
            "http://127.0.0.1:31337",
            GitScope::Project(project_id),
            "/outside/docs/report page.html",
        )
        .unwrap();
        let url = url::Url::parse(&url).unwrap();
        assert_eq!(
            url.path(),
            format!("/rpc/projects/{project_id}/binary-file")
        );
        assert_eq!(
            url.query_pairs().next().unwrap().1,
            "/outside/docs/report page.html"
        );
    }

    #[test]
    fn scoped_asset_url_preserves_directory_shape_for_relative_subresources() {
        let project_id = server_contract::ProjectId::from_uuid(Uuid::from_u128(2));
        let url = scoped_asset_file_url(
            "http://127.0.0.1:31337/ignored",
            GitScope::Project(project_id),
            "docs/日本語 #1/index.html",
        )
        .unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        assert_eq!(
            parsed.path(),
            format!(
                "/rpc/projects/{project_id}/asset/docs/%E6%97%A5%E6%9C%AC%E8%AA%9E%20%231/index.html"
            )
        );
    }
}

/// Keep provider-specific states on the wire, including future values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Passed,
    Failed,
    Running,
    Other,
}

pub fn check_outcome(status: &str) -> CheckOutcome {
    match status {
        "SUCCESS" => CheckOutcome::Passed,
        "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "CANCELLED"
        | "STALE" => CheckOutcome::Failed,
        "PENDING" | "EXPECTED" | "IN_PROGRESS" | "QUEUED" | "WAITING" | "REQUESTED" => {
            CheckOutcome::Running
        }
        _ => CheckOutcome::Other,
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;

    #[test]
    fn handles_both_check_runs_and_status_contexts() {
        assert_eq!(check_outcome("ERROR"), CheckOutcome::Failed);
        assert_eq!(check_outcome("TIMED_OUT"), CheckOutcome::Failed);
        assert_eq!(check_outcome("PENDING"), CheckOutcome::Running);
        assert_eq!(check_outcome("IN_PROGRESS"), CheckOutcome::Running);
        assert_eq!(check_outcome("SUCCESS"), CheckOutcome::Passed);
        assert_eq!(check_outcome("SKIPPED"), CheckOutcome::Other);
        assert_eq!(check_outcome("FUTURE_VALUE"), CheckOutcome::Other);
    }
}
