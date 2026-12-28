//! Resolve path-shaped conversation text before the desktop decorates it as a
//! link. The batch endpoint makes link rendering truthful without one request
//! per code span.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use server_contract::{PathProbe, PathProbeBatchResponse, PathProbeRequest};

use super::path_resolve::{network_path_allowed, resolve_workspace_path, WorkspacePath};
use crate::{ApiError, AppState};

const MAX_PROBE_PATHS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Directory,
}

impl EntryKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbedPath {
    kind: EntryKind,
    absolute: PathBuf,
    line: Option<u32>,
    column: Option<u32>,
}

fn split_trailing_number(raw: &str) -> Option<(&str, u32)> {
    let (head, tail) = raw.rsplit_once(':')?;
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    tail.parse().ok().map(|number| (head, number))
}

fn split_position(raw: &str) -> (&str, Option<u32>, Option<u32>) {
    let Some((head, first)) = split_trailing_number(raw) else {
        return (raw, None, None);
    };
    match split_trailing_number(head) {
        Some((head, second)) => (head, Some(second), Some(first)),
        None => (head, Some(first), None),
    }
}

fn fragment_position(fragment: &str) -> Option<(&str, Option<&str>)> {
    fn coordinate(value: &str) -> Option<(&str, Option<&str>)> {
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let (line, column) = match value.split_once('C') {
            Some((line, column)) if number(column) => (line, Some(column)),
            _ => (value, None),
        };
        number(line).then_some((line, column))
    }
    let start = match fragment.split_once("-L") {
        Some((start, end)) => {
            coordinate(end)?;
            start
        }
        None => fragment,
    };
    coordinate(start)
}

/// Normalize once before both exact and indexed lookup. Clients also send
/// already decoded filesystem paths, so only decode escapes inside URLs.
fn probe_input(raw: &str) -> Option<Cow<'_, str>> {
    let raw = raw.trim();
    let (path, position) = raw
        .rsplit_once("#L")
        .and_then(|(path, fragment)| fragment_position(fragment).map(|pos| (path, Some(pos))))
        .unwrap_or((raw, None));
    let mut path = if path
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
    {
        let (authority, rest) = path[7..].split_once('/')?;
        if (!authority.is_empty() && !authority.eq_ignore_ascii_case("localhost"))
            || rest.starts_with(['/', '\\'])
            || rest.contains(['?', '#'])
        {
            return None;
        }
        let url = reqwest::Url::parse(path).ok()?;
        let file = url
            .to_file_path()
            .ok()?
            .into_os_string()
            .into_string()
            .ok()?;
        if file.starts_with(['/', '\\']) && file[1..].starts_with(['/', '\\']) {
            return None;
        }
        Cow::Owned(file)
    } else {
        let (base, line, _) = split_position(path);
        if line.is_some()
            && [
                "javascript",
                "data",
                "file",
                "http",
                "https",
                "tel",
                "mailto",
            ]
            .iter()
            .any(|scheme| base.eq_ignore_ascii_case(scheme))
        {
            return None;
        }
        if let Some((scheme, rest)) = base.split_once(':') {
            let drive = scheme.len() == 1 && rest.starts_with(['/', '\\']);
            if !drive
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
            {
                return None;
            }
        }
        Cow::Borrowed(path)
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    if let Some((line, column)) = position {
        let target = path.to_mut();
        target.push(':');
        target.push_str(line);
        if let Some(column) = column {
            target.push(':');
            target.push_str(column);
        }
    }
    Some(path)
}

async fn entry_kind(path: &Path, candidates: &[String]) -> Option<EntryKind> {
    let roots: Vec<_> = candidates.iter().map(String::as_str).collect();
    entry_kind_using(path, &roots, cfg!(windows), tokio::fs::metadata(path)).await
}

async fn entry_kind_using(
    path: &Path,
    candidates: &[&str],
    windows: bool,
    metadata: impl std::future::Future<Output = std::io::Result<std::fs::Metadata>>,
) -> Option<EntryKind> {
    if !network_path_allowed(&path.to_string_lossy(), candidates, windows) {
        return None;
    }
    let metadata = metadata.await.ok()?;
    Some(if metadata.is_dir() {
        EntryKind::Directory
    } else {
        EntryKind::File
    })
}

async fn probe_reference(raw: &str, candidates: &[String]) -> Option<ProbedPath> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (stripped, line, column) = split_position(trimmed);
    let mut forms = vec![(trimmed, None, None)];
    if stripped != trimmed {
        forms.push((stripped, line, column));
    }

    for (reference, line, column) in forms {
        let expanded = filesystem::expand_home_tilde(reference);
        let reference = expanded.as_deref().unwrap_or(reference);
        if !network_path_allowed(
            reference,
            &candidates.iter().map(String::as_str).collect::<Vec<_>>(),
            cfg!(windows),
        ) {
            continue;
        }
        let path = Path::new(reference);
        if path.is_absolute() {
            if let Some(kind) = entry_kind(path, candidates).await {
                return Some(ProbedPath {
                    kind,
                    absolute: path.to_path_buf(),
                    line,
                    column,
                });
            }
            continue;
        }
        for candidate in candidates {
            let joined = Path::new(candidate).join(reference);
            if let Some(kind) = entry_kind(&joined, candidates).await {
                return Some(ProbedPath {
                    kind,
                    absolute: joined,
                    line,
                    column,
                });
            }
        }
    }
    None
}

// Only the worktree (first candidate) drives conversation retries. Other
// open projects remain lookup fallbacks, never invalidation sources.
type PrimaryIndex = tokio::sync::OnceCell<(
    std::sync::Arc<file_search_cache::RepoIndex>,
    Option<(u64, u64)>,
)>;

async fn probe_via_name_index(
    primary: &PrimaryIndex,
    state: &AppState,
    raw: &str,
    candidates: &[String],
) -> Result<Option<ProbedPath>, ApiError> {
    let trimmed = raw.trim();
    let (stripped, line, column) = split_position(trimmed);
    if !network_path_allowed(
        stripped,
        &candidates.iter().map(String::as_str).collect::<Vec<_>>(),
        cfg!(windows),
    ) {
        return Ok(None);
    }
    if filesystem::expand_home_tilde(stripped)
        .as_deref()
        .map(|expanded| Path::new(expanded).is_absolute())
        .unwrap_or_else(|| Path::new(stripped).is_absolute())
    {
        return Ok(None);
    }

    for (position, candidate) in candidates.iter().enumerate() {
        let root = Path::new(candidate);
        let joined = root.join(stripped);
        if !network_path_allowed(
            &joined.to_string_lossy(),
            &[candidate.as_str()],
            cfg!(windows),
        ) {
            continue;
        }
        let relative = if position == 0 && root.is_dir() {
            let (index, _) = primary
                .get_or_init(|| async {
                    state.runtime().file_search_cache().probe_index(root).await
                })
                .await;
            file_search_cache::resolve_name_in_index(index, stripped)
        } else {
            super::projects::resolve_in_root(state, root, stripped).await
        };
        let Some(relative) = relative else {
            continue;
        };
        let absolute = root.join(relative.trim_start_matches('/'));
        if let Some(kind) = entry_kind(&absolute, candidates).await {
            return Ok(Some(ProbedPath {
                kind,
                absolute,
                line,
                column,
            }));
        }
    }
    Ok(None)
}

async fn probe_path(
    primary: &PrimaryIndex,
    state: &AppState,
    raw: &str,
    candidates: &[String],
    name_candidates: &[String],
) -> Result<PathProbe, ApiError> {
    let probed = if let Some(input) = probe_input(raw) {
        match probe_reference(&input, candidates).await {
            Some(probed) => Some(probed),
            None => probe_via_name_index(primary, state, &input, name_candidates).await?,
        }
    } else {
        None
    };
    let Some(probed) = probed else {
        return Ok(PathProbe {
            exists: false,
            kind: None,
            absolute_path: None,
            root: None,
            relative_path: None,
            line: None,
            column: None,
        });
    };

    let absolute = probed.absolute.to_string_lossy().into_owned();
    let (root, relative_path) =
        match resolve_workspace_path(&absolute, candidates.iter().map(String::as_str)) {
            WorkspacePath::Scoped { root, relative } => (
                Some(root.to_string_lossy().into_owned()),
                Some(relative.trim_start_matches('/').to_string()),
            ),
            WorkspacePath::Internal(_) | WorkspacePath::External(_) | WorkspacePath::Refused => {
                (None, None)
            }
        };
    Ok(PathProbe {
        exists: true,
        kind: Some(probed.kind.as_str().to_string()),
        absolute_path: Some(absolute),
        root,
        relative_path,
        line: probed.line,
        column: probed.column,
    })
}

pub(super) async fn probe_paths(
    state: &AppState,
    request: PathProbeRequest,
    candidates: &[String],
) -> Result<PathProbeBatchResponse, ApiError> {
    probe_paths_scoped(state, request, candidates, candidates).await
}

/// Exact paths can be probed in registered roots without walking them. Only
/// the supplied name roots may create indexes and freshness subscriptions.
pub(super) async fn probe_paths_scoped(
    state: &AppState,
    request: PathProbeRequest,
    candidates: &[String],
    name_candidates: &[String],
) -> Result<PathProbeBatchResponse, ApiError> {
    if request.paths.len() > MAX_PROBE_PATHS {
        return Err(ApiError::BadRequest(format!(
            "at most {MAX_PROBE_PATHS} paths may be probed per request"
        )));
    }
    let primary = PrimaryIndex::new();
    let results = futures::future::try_join_all(
        request
            .paths
            .iter()
            .map(|raw| probe_path(&primary, state, raw, candidates, name_candidates)),
    )
    .await?;
    Ok(PathProbeBatchResponse {
        name_index: primary.get().and_then(|(_, stamp)| *stamp),
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_network_path_never_polls_the_metadata_operation() {
        for path in [
            r"\\server\share\file.md",
            "//server/share/file.md",
            r"\\?\UNC\server\share",
            r"\\opened\share\project\..\private",
            r"\\opened\share\..\other\doc",
            r"\\opened\share\..\..\other\share\doc",
        ] {
            assert!(
                entry_kind_using(Path::new(path), &[r"\\opened\share\project"], true, async {
                    panic!("network metadata must not be requested");
                })
                .await
                .is_none()
            );
        }
    }

    #[tokio::test]
    async fn an_opened_network_root_and_posix_spellings_can_poll_metadata() {
        let local = tempfile::tempdir().unwrap();
        for (path, roots, windows) in [
            (
                r"\\opened\share\project\doc",
                vec![r"\\opened\share\project"],
                true,
            ),
            ("//tmp/x", vec![], false),
            (r"\\server\share\doc", vec![], false),
        ] {
            assert_eq!(
                entry_kind_using(
                    Path::new(path),
                    &roots,
                    windows,
                    tokio::fs::metadata(local.path())
                )
                .await,
                Some(EntryKind::Directory)
            );
        }
    }

    #[test]
    fn splits_line_and_column_without_eating_other_colons() {
        assert_eq!(
            split_position("src/main.rs:12:5"),
            ("src/main.rs", Some(12), Some(5))
        );
        assert_eq!(
            split_position("C:/src/main.rs"),
            ("C:/src/main.rs", None, None)
        );
        assert_eq!(split_position("note:draft"), ("note:draft", None, None));
    }

    #[tokio::test]
    async fn local_file_urls_and_fragments_reach_the_scoped_probe() {
        let app = crate::test_support::app().await;
        let root = app.dir.path();
        let file = root.join("main file.rs");
        std::fs::write(&file, "").unwrap();
        let url = reqwest::Url::from_file_path(&file).unwrap();
        let local = url.as_str().replacen("file://", "file://localhost", 1);
        let request = PathProbeRequest {
            paths: vec![
                format!("{url}#L12-L20"),
                format!("{local}#L10C2-L20C4"),
                "main file.rs#L7".into(),
                "file://remote-host/share/main%20file.rs".into(),
                "file:////host/share/main.rs".into(),
                "file:///%2Fhost/share/main.rs".into(),
                "file:///%5Chost/share/main.rs".into(),
                "javascript:main.rs#L12".into(),
                "javascript:123".into(),
                "data:42".into(),
                "data:text/plain,main.rs".into(),
                "other://localhost/main.rs".into(),
            ],
        };
        let batch = probe_paths(&app.state, request, &[root.to_string_lossy().into_owned()])
            .await
            .unwrap();
        for (probe, expected) in batch
            .results
            .iter()
            .zip([(12, None), (10, Some(2)), (7, None)])
        {
            assert!(probe.exists);
            assert_eq!(probe.relative_path.as_deref(), Some("main file.rs"));
            assert_eq!((probe.line.unwrap(), probe.column), expected);
        }
        assert!(batch.results[3..].iter().all(|p| !p.exists));
        assert!(batch.name_index.is_none());
    }

    #[tokio::test]
    async fn resolves_files_directories_and_positions() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/main.rs"), "fn main() {}").unwrap();
        let candidates = vec![root.path().to_string_lossy().into_owned()];

        let file = probe_reference("src/main.rs:12:5", &candidates)
            .await
            .unwrap();
        assert_eq!(file.kind, EntryKind::File);
        assert_eq!((file.line, file.column), (Some(12), Some(5)));
        assert_eq!(
            probe_reference("src", &candidates).await.unwrap().kind,
            EntryKind::Directory
        );
        assert!(probe_reference("src/missing.rs", &candidates)
            .await
            .is_none());
    }
}
