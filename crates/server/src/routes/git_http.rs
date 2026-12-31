//! Git's smart HTTP protocol for cloud sessions: a session's computer pushes
//! the state each turn starts from to `/git/<session>` and fetches the state
//! it ends in. Served by `git http-backend`, which speaks every protocol
//! version and request encoding git clients use. The instance gateway
//! authenticates callers before requests reach this server.
use crate::{ApiError, AppState};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, FromRef, Path, RawQuery, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use futures::TryStreamExt;
use local_runtime::cloud;
use std::path::{Path as FsPath, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::io::{ReaderStream, StreamReader};
use uuid::Uuid;

/// Where sessions' repositories live on this server.
#[derive(Clone)]
pub(crate) struct CloudRepositories(pub PathBuf);

impl FromRef<AppState> for CloudRepositories {
    fn from_ref(state: &AppState) -> Self {
        Self(state.runtime().cloud_repository_root())
    }
}

pub(crate) fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    CloudRepositories: FromRef<S>,
{
    Router::new()
        .route("/:session/info/refs", get(serve))
        .route("/:session/git-upload-pack", post(serve))
        .route("/:session/git-receive-pack", post(serve))
        .route(
            "/:session/lfs/:oid",
            get(lfs_get).head(lfs_head).put(lfs_put),
        )
        .layer(DefaultBodyLimit::disable())
}

/// The session's repository, made on the first push. It takes pushes only
/// into the session's own refs and checks every object it gets.
async fn repository(
    root: &FsPath,
    session: Uuid,
    create: bool,
) -> Result<Option<PathBuf>, ApiError> {
    let path = root.join(session.to_string());
    if path.join(".git").exists() {
        return Ok(Some(path));
    }
    if !create {
        return Ok(None);
    }
    tokio::fs::create_dir_all(root)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let staging = tempfile::tempdir_in(root).map_err(|e| ApiError::Internal(e.to_string()))?;
    let repo = staging.path();
    // A hidden ref cannot be pushed to, so hiding everything but the
    // session's namespace confines pushes to it.
    let own = format!("!refs/chro/sessions/{session}/");
    let setup: [&[&str]; 9] = [
        &["init", "-q", "-b", "main"],
        &["config", "user.name", "Chro"],
        &["config", "user.email", "agent@localhost"],
        &["config", "receive.fsckObjects", "true"],
        &["config", "receive.denyDeletes", "true"],
        &["config", "receive.denyNonFastForwards", "true"],
        &["config", "http.receivepack", "true"],
        &["config", "--add", "receive.hideRefs", "refs/"],
        &["config", "--add", "receive.hideRefs", &own],
    ];
    for args in setup {
        cloud::git(repo, args)
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
    }
    cloud::lfs::enable(repo)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let staged = staging.keep();
    match tokio::fs::rename(&staged, &path).await {
        Ok(()) => Ok(Some(path)),
        // Another push made it first.
        Err(_) if path.join(".git").exists() => {
            let _ = tokio::fs::remove_dir_all(&staged).await;
            Ok(Some(path))
        }
        Err(e) => Err(ApiError::Internal(e.to_string())),
    }
}

/// Only the session's own refs, so a push cannot touch anything else here.
fn allowed_service(path: &str, query: Option<&str>) -> Option<&'static str> {
    let service = if path.ends_with("/info/refs") {
        query?
            .split('&')
            .find_map(|pair| pair.strip_prefix("service="))?
    } else {
        path.rsplit('/').next()?
    };
    match service {
        "git-upload-pack" => Some("git-upload-pack"),
        "git-receive-pack" => Some("git-receive-pack"),
        _ => None,
    }
}

async fn serve(
    State(CloudRepositories(root)): State<CloudRepositories>,
    Path(session): Path<Uuid>,
    RawQuery(query): RawQuery,
    request: Request,
) -> Result<Response, ApiError> {
    let method = request.method().clone();
    let uri_path = request.uri().path().to_string();
    let Some(service) = allowed_service(&uri_path, query.as_deref()) else {
        return Ok((StatusCode::FORBIDDEN, "Only git fetch and push are served").into_response());
    };
    let Some(repo) = repository(&root, session, service == "git-receive-pack").await? else {
        return Ok((
            StatusCode::NOT_FOUND,
            "This session has no repository here yet",
        )
            .into_response());
    };
    let suffix = uri_path
        .rsplit_once(&format!("/{session}"))
        .map(|(_, rest)| rest.to_string())
        .unwrap_or_default();
    let headers = request.headers().clone();
    backend(
        &repo,
        &method,
        &suffix,
        query.as_deref(),
        &headers,
        request.into_body(),
    )
    .await
}

/// The session repository's LFS object `oid`, if the request names a valid
/// one in an existing repository.
async fn lfs_object(
    root: &FsPath,
    session: Uuid,
    oid: &str,
) -> Result<Option<(PathBuf, PathBuf)>, ApiError> {
    if !cloud::lfs::valid_oid(oid) {
        return Err(ApiError::BadRequest("Invalid LFS object id".into()));
    }
    let Some(repo) = repository(root, session, false).await? else {
        return Ok(None);
    };
    let storage = cloud::lfs::storage(&repo)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let path = cloud::lfs::object_path(&storage, oid);
    Ok(Some((storage, path)))
}

async fn lfs_head(
    State(CloudRepositories(root)): State<CloudRepositories>,
    Path((session, oid)): Path<(Uuid, String)>,
) -> Result<StatusCode, ApiError> {
    Ok(match lfs_object(&root, session, &oid).await? {
        Some((_, path)) if path.is_file() => StatusCode::OK,
        _ => StatusCode::NOT_FOUND,
    })
}

async fn lfs_get(
    State(CloudRepositories(root)): State<CloudRepositories>,
    Path((session, oid)): Path<(Uuid, String)>,
) -> Result<Response, ApiError> {
    let Some((_, path)) = lfs_object(&root, session, &oid).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Ok(file) = tokio::fs::File::open(&path).await else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    Ok(Body::from_stream(ReaderStream::new(file)).into_response())
}

/// Takes an LFS object for the session's repository. The content is checked
/// against its id before it is kept.
async fn lfs_put(
    State(CloudRepositories(root)): State<CloudRepositories>,
    Path((session, oid)): Path<(Uuid, String)>,
    request: Request,
) -> Result<StatusCode, ApiError> {
    let Some((storage, _)) = lfs_object(&root, session, &oid).await? else {
        return Ok(StatusCode::NOT_FOUND);
    };
    let staging = storage.join("tmp");
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let staged = staging.join(format!("{oid}.{}.upload", Uuid::new_v4()));
    let mut file = tokio::fs::File::create(&staged)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let mut reader = StreamReader::new(
        request
            .into_body()
            .into_data_stream()
            .map_err(std::io::Error::other),
    );
    tokio::io::copy(&mut reader, &mut file)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    file.sync_all()
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    drop(file);
    cloud::lfs::store_file(&storage, &oid, &staged)
        .await
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    Ok(StatusCode::CREATED)
}

/// Runs `git http-backend` as the CGI program it is.
async fn backend(
    repo: &FsPath,
    method: &Method,
    path_info: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let header = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let mut command = process::tokio_command("git");
    command
        .arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("GIT_PROJECT_ROOT", repo)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "chro")
        .env("REMOTE_ADDR", "127.0.0.1")
        .env("GATEWAY_INTERFACE", "CGI/1.1")
        .env("REQUEST_METHOD", method.as_str())
        .env("PATH_INFO", path_info)
        .env("QUERY_STRING", query.unwrap_or(""))
        .env("CONTENT_TYPE", header(header::CONTENT_TYPE))
        .env("HTTP_CONTENT_ENCODING", header(header::CONTENT_ENCODING))
        .env(
            "GIT_PROTOCOL",
            headers
                .get("git-protocol")
                .and_then(|v| v.to_str().ok())
                .unwrap_or(""),
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
    {
        command.env("CONTENT_LENGTH", length);
    }
    let mut child = command
        .spawn()
        .map_err(|e| ApiError::Internal(format!("git http-backend: {e}")))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");

    let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
    let feed = tokio::spawn(async move {
        let copied = tokio::io::copy(&mut reader, &mut stdin).await;
        let _ = stdin.shutdown().await;
        copied
    });

    let mut stdout = BufReader::new(stdout);
    let mut response = Response::builder();
    let mut status = StatusCode::OK;
    loop {
        let mut line = String::new();
        if stdout
            .read_line(&mut line)
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?
            == 0
        {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("status") {
            status = value
                .split(' ')
                .next()
                .and_then(|code| code.parse().ok())
                .and_then(|code| StatusCode::from_u16(code).ok())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        } else if let Ok(value) = HeaderValue::from_str(value) {
            response = response.header(name, value);
        }
    }
    tokio::spawn(async move {
        let _ = feed.await;
        let mut message = String::new();
        let _ = tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut message).await;
        if let Ok(exit) = child.wait().await {
            if !exit.success() || !message.trim().is_empty() {
                tracing::warn!(%exit, stderr = %message.trim(), "git http-backend");
            }
        }
    });
    response
        .status(status)
        .body(Body::from_stream(ReaderStream::new(stdout)))
        .map_err(|e| ApiError::Internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use local_runtime::cloud::{
        transport::{refs, Remote},
        workstate,
    };

    async fn serve_repositories(root: PathBuf) -> String {
        let app = Router::new()
            .nest("/git", router::<CloudRepositories>())
            .with_state(CloudRepositories(root));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }

    async fn checkout(dir: &FsPath) {
        tokio::fs::create_dir_all(dir).await.unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.test"],
        ] {
            cloud::git(dir, args).await.unwrap();
        }
        tokio::fs::write(dir.join("big.txt"), "x".repeat(200_000))
            .await
            .unwrap();
        tokio::fs::write(dir.join("a.txt"), "a\n").await.unwrap();
        cloud::git(dir, &["add", "-A"]).await.unwrap();
        cloud::git(dir, &["commit", "-q", "-m", "base"])
            .await
            .unwrap();
    }

    /// A whole turn over HTTP: this computer pushes its dirty state, the
    /// machine restores it, works, records a result, and this computer
    /// fetches exactly that result back.
    #[tokio::test]
    async fn a_turn_travels_over_smart_http_and_back() {
        let temp = tempfile::tempdir().unwrap();
        let machine_root = temp.path().join("machine");
        let endpoint = serve_repositories(machine_root.clone()).await;
        let local = temp.path().join("local");
        checkout(&local).await;
        cloud::git(&local, &["config", "core.autocrlf", "true"])
            .await
            .unwrap();
        tokio::fs::write(local.join("a.txt"), "edited here\r\n")
            .await
            .unwrap();
        tokio::fs::write(local.join("new.txt"), "untracked\n")
            .await
            .unwrap();

        let (session, turn) = (Uuid::new_v4(), Uuid::new_v4());
        let remote = Remote::new(&endpoint, session, "token");
        let start = workstate::capture(&local).await.unwrap();
        remote
            .push(&local, &start, &refs::snapshot(session, turn))
            .await
            .unwrap();

        let machine = machine_root.join(session.to_string());
        cloud::git(&machine, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        workstate::restore(&machine, &start).await.unwrap();
        assert_eq!(
            tokio::fs::read(machine.join("a.txt")).await.unwrap(),
            b"edited here\n"
        );
        assert!(workstate::matches(&machine, &start).await.unwrap());
        tokio::fs::write(machine.join("agent.txt"), "agent\n")
            .await
            .unwrap();
        cloud::git(&machine, &["add", "-A"]).await.unwrap();
        cloud::git(&machine, &["commit", "-q", "-m", "agent"])
            .await
            .unwrap();
        let machine_run = Uuid::new_v4();
        let end = workstate::capture(&machine).await.unwrap();
        cloud::git(
            &machine,
            &["update-ref", &refs::result(session, machine_run), &end],
        )
        .await
        .unwrap();

        remote
            .fetch(
                &local,
                &refs::result(session, machine_run),
                &refs::result(session, turn),
            )
            .await
            .unwrap();
        assert!(workstate::matches(&local, &start).await.unwrap());
        workstate::restore(&local, &end).await.unwrap();
        assert!(workstate::matches(&local, &end).await.unwrap());
        assert_eq!(
            cloud::git(&local, &["status", "--porcelain"])
                .await
                .unwrap(),
            ""
        );
        assert_eq!(
            cloud::git(&local, &["log", "-1", "--format=%s"])
                .await
                .unwrap(),
            "agent"
        );
        assert_eq!(
            tokio::fs::read_to_string(local.join("agent.txt"))
                .await
                .unwrap(),
            "agent\n"
        );
    }

    /// The second turn sends only what the machine lacks: the large file it
    /// already has is not sent again.
    #[tokio::test]
    async fn a_later_turn_sends_only_new_objects() {
        let temp = tempfile::tempdir().unwrap();
        let machine_root = temp.path().join("machine");
        let endpoint = serve_repositories(machine_root.clone()).await;
        let local = temp.path().join("local");
        checkout(&local).await;
        let session = Uuid::new_v4();
        let remote = Remote::new(&endpoint, session, "token");
        let first = workstate::capture(&local).await.unwrap();
        remote
            .push(&local, &first, &refs::snapshot(session, Uuid::new_v4()))
            .await
            .unwrap();
        let machine = machine_root.join(session.to_string());
        let size = |dir: PathBuf| async move {
            let out = cloud::git(&dir, &["count-objects", "-v"]).await.unwrap();
            out.lines()
                .filter_map(|l| l.split_once(": "))
                .filter(|(k, _)| *k == "size" || *k == "size-pack")
                .map(|(_, v)| v.parse::<u64>().unwrap())
                .sum::<u64>()
        };
        let after_first = size(machine.clone()).await;

        tokio::fs::write(local.join("a.txt"), "second turn\n")
            .await
            .unwrap();
        let second = workstate::capture(&local).await.unwrap();
        remote
            .push(&local, &second, &refs::snapshot(session, Uuid::new_v4()))
            .await
            .unwrap();
        let grown = size(machine.clone()).await - after_first;
        assert!(
            grown < 20,
            "the second push grew the machine's objects by {grown} KiB"
        );
    }

    #[tokio::test]
    async fn pushes_outside_the_sessions_refs_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let endpoint = serve_repositories(temp.path().join("machine")).await;
        let local = temp.path().join("local");
        checkout(&local).await;
        let (session, other) = (Uuid::new_v4(), Uuid::new_v4());
        let head = cloud::git(&local, &["rev-parse", "HEAD"]).await.unwrap();
        let remote = Remote::new(&endpoint, session, "token");
        assert!(remote.push(&local, &head, "refs/heads/main").await.is_err());
        assert!(remote
            .push(&local, &head, &refs::snapshot(other, Uuid::new_v4()))
            .await
            .is_err());
        remote
            .push(&local, &head, &refs::snapshot(session, Uuid::new_v4()))
            .await
            .unwrap();
    }

    /// LFS objects go up and come back by id, and content that does not
    /// hash to its id is refused.
    #[tokio::test]
    async fn lfs_objects_travel_by_id_and_are_checked() {
        let temp = tempfile::tempdir().unwrap();
        let endpoint = serve_repositories(temp.path().join("machine")).await;
        let local = temp.path().join("local");
        checkout(&local).await;
        let session = Uuid::new_v4();
        let remote = Remote::new(&endpoint, session, "token");
        let head = cloud::git(&local, &["rev-parse", "HEAD"]).await.unwrap();
        remote
            .push(&local, &head, &refs::snapshot(session, Uuid::new_v4()))
            .await
            .unwrap();

        let content = b"weights".to_vec();
        let oid = cloud::lfs::object_id(&content);
        let source = temp.path().join("object");
        tokio::fs::write(&source, &content).await.unwrap();
        assert!(!remote.lfs_has(&oid).await.unwrap());
        remote.lfs_upload(&oid, &source).await.unwrap();
        assert!(remote.lfs_has(&oid).await.unwrap());

        let storage = temp.path().join("back");
        remote.lfs_download(&oid, &storage).await.unwrap();
        assert_eq!(
            tokio::fs::read(cloud::lfs::object_path(&storage, &oid))
                .await
                .unwrap(),
            content
        );

        let other = cloud::lfs::object_id(b"other");
        assert!(remote.lfs_upload(&other, &source).await.is_err());
        assert!(!remote.lfs_has(&other).await.unwrap());
    }

    #[tokio::test]
    async fn fetching_from_a_session_never_pushed_to_is_not_found() {
        let temp = tempfile::tempdir().unwrap();
        let endpoint = serve_repositories(temp.path().join("machine")).await;
        let local = temp.path().join("local");
        checkout(&local).await;
        let session = Uuid::new_v4();
        let remote = Remote::new(&endpoint, session, "token");
        let error = remote
            .fetch(
                &local,
                &refs::result(session, Uuid::new_v4()),
                "refs/chro/x",
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not found"), "{error}");
        assert!(!temp
            .path()
            .join("machine")
            .join(session.to_string())
            .exists());
    }

    #[test]
    fn only_fetch_and_push_are_served() {
        assert_eq!(
            allowed_service("/git/x/info/refs", Some("service=git-upload-pack")),
            Some("git-upload-pack")
        );
        assert_eq!(
            allowed_service("/git/x/git-receive-pack", None),
            Some("git-receive-pack")
        );
        assert_eq!(allowed_service("/git/x/info/refs", None), None);
        assert_eq!(
            allowed_service("/git/x/info/refs", Some("service=git-upload-archive")),
            None
        );
    }
}
