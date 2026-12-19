use approvals::ApprovalError;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chro_image::ImageError;
use executors::{ExecutorError, McpConfigError};
use file_search_cache::FileSearchError;
use filesystem::FilesystemError;
use git::{GitCliError, GitServiceError};
use local_runtime::RuntimeError;
use server_contract::{GitFailure, RpcError, RpcErrorBody};
use thiserror::Error;
use tracing::error;

#[derive(Error, Debug)]
pub(crate) enum ApiError {
    #[error("not found")]
    NotFound,
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("internal error: {0}")]
    Internal(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    SerdeUuid(#[from] uuid::Error),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Approval(#[from] ApprovalError),
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    McpConfig(#[from] McpConfigError),
    #[error(transparent)]
    Filesystem(#[from] FilesystemError),
    #[error(transparent)]
    FileSearch(#[from] FileSearchError),
    #[error(transparent)]
    Executor(#[from] ExecutorError),
    #[error(transparent)]
    Git(#[from] GitServiceError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match &self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, self.to_string()).into_response(),
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, self.to_string()).into_response(),
            ApiError::Internal(msg) => {
                error!("internal error: {msg}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
            }
            ApiError::Sqlx(err) => {
                // A missing row is "resource not found", not a server fault. Map it
                // to 404 so callers (and WebSocket handshakes for deleted/unknown
                // ids) get the correct status instead of a 500, and so the server
                // log isn't flooded with ERROR lines for routine not-found lookups.
                if matches!(err, sqlx::Error::RowNotFound) {
                    return (StatusCode::NOT_FOUND, "not found").into_response();
                }
                error!("sqlx error: {err}");
                (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response()
            }
            ApiError::SerdeUuid(err) => {
                error!("uuid parse error: {err}");
                (StatusCode::BAD_REQUEST, "invalid uuid").into_response()
            }
            ApiError::Runtime(err) => match err {
                RuntimeError::Filesystem(FilesystemError::RevisionConflict) => {
                    (StatusCode::CONFLICT, err.to_string()).into_response()
                }
                RuntimeError::BadRequest(_) | RuntimeError::Invalid(_) => {
                    (StatusCode::BAD_REQUEST, err.to_string()).into_response()
                }
                RuntimeError::NotFound(_) => {
                    (StatusCode::NOT_FOUND, err.to_string()).into_response()
                }
                RuntimeError::Unsupported(_) => {
                    (StatusCode::BAD_REQUEST, err.to_string()).into_response()
                }
                RuntimeError::Skills(_) => {
                    (StatusCode::BAD_REQUEST, err.to_string()).into_response()
                }
                RuntimeError::SessionBusy | RuntimeError::QueueChanged => {
                    (StatusCode::CONFLICT, err.to_string()).into_response()
                }
                RuntimeError::Git(git_err) => git_refusal(git_err),
                RuntimeError::RebaseWouldDiscardForkAnchor => refusal(
                    StatusCode::CONFLICT,
                    err.to_string(),
                    Some(GitFailure::ForkHasNoCommits),
                ),
                _ => {
                    error!(?err, "runtime error");
                    (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
                }
            },
            ApiError::Approval(err) => match err {
                ApprovalError::NotFound => (StatusCode::NOT_FOUND, err.to_string()).into_response(),
                ApprovalError::AlreadyCompleted => {
                    (StatusCode::BAD_REQUEST, err.to_string()).into_response()
                }
                ApprovalError::Database(_) | ApprovalError::Malformed(_) => {
                    error!(?err, "approval storage error");
                    (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
                }
            },
            ApiError::Image(err) => match err {
                ImageError::NotFound => (StatusCode::NOT_FOUND, err.to_string()).into_response(),
                _ => (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
            },
            ApiError::McpConfig(err @ McpConfigError::Unsupported(_)) => {
                (StatusCode::BAD_REQUEST, err.to_string()).into_response()
            }
            ApiError::McpConfig(err) => {
                error!(?err, "mcp config error");
                (StatusCode::INTERNAL_SERVER_ERROR, "mcp_config_error").into_response()
            }
            ApiError::Filesystem(err) => match err {
                FilesystemError::RevisionConflict => {
                    (StatusCode::CONFLICT, err.to_string()).into_response()
                }
                FilesystemError::Timeout(_) => {
                    (StatusCode::REQUEST_TIMEOUT, err.to_string()).into_response()
                }
                FilesystemError::Io(inner) => {
                    error!(?inner, "filesystem io error");
                    (StatusCode::BAD_REQUEST, "filesystem error").into_response()
                }
                FilesystemError::NotFile | FilesystemError::NotFound => {
                    (StatusCode::NOT_FOUND, err.to_string()).into_response()
                }
                _ => (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
            },
            ApiError::FileSearch(err) => {
                error!(?err, "file search error");
                (StatusCode::INTERNAL_SERVER_ERROR, "file search error").into_response()
            }
            ApiError::Git(err) => git_refusal(err),
            ApiError::Executor(err) => match &err {
                ExecutorError::ExecutableNotFound { .. } => {
                    (StatusCode::NOT_FOUND, err.to_string()).into_response()
                }
                _ => {
                    error!(?err, "executor error");
                    (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
                }
            },
        }
    }
}

/// A refused Git operation, with the failure the client words it by.
fn git_refusal(error: &GitServiceError) -> Response {
    let failure = crate::git_failure::classify(error);
    let status = match failure {
        Some(failure) if failure.is_state_conflict() => StatusCode::CONFLICT,
        Some(_) => StatusCode::BAD_REQUEST,
        None => match error {
            GitServiceError::ReferenceChanged(_) => StatusCode::CONFLICT,
            GitServiceError::UnbornHead
            | GitServiceError::NoStagedChanges
            | GitServiceError::InvalidRepository(_)
            | GitServiceError::BranchNotFound(_)
            | GitServiceError::ReferenceNotFound(_)
            | GitServiceError::GitCLI(GitCliError::CommandFailed(_)) => StatusCode::BAD_REQUEST,
            _ => {
                error!(?error, "git error");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        },
    };
    refusal(status, error.to_string(), failure)
}

fn refusal(status: StatusCode, message: String, git: Option<GitFailure>) -> Response {
    (
        status,
        Json(RpcErrorBody {
            error: RpcError { message, git },
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_conflicts_return_http_409_through_both_error_paths() {
        for error in [
            ApiError::Filesystem(FilesystemError::RevisionConflict),
            ApiError::Runtime(RuntimeError::Filesystem(FilesystemError::RevisionConflict)),
        ] {
            assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
        }
    }

    #[test]
    fn a_busy_session_is_a_conflict_not_a_server_error() {
        let response = ApiError::Runtime(RuntimeError::SessionBusy).into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    async fn body(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn uncommitted_changes_reach_the_client_as_a_dirty_worktree() {
        let error = ApiError::Runtime(RuntimeError::Git(GitServiceError::WorktreeDirty(
            "worktree".into(),
            "uncommitted changes in tracked file: src/lib.rs".into(),
        )));
        assert_eq!(
            body(error.into_response()).await,
            (
                StatusCode::CONFLICT,
                serde_json::json!({"error": {
                    "message": "worktree has uncommitted changes: \
                                uncommitted changes in tracked file: src/lib.rs",
                    "git": "worktree_dirty"
                }})
            )
        );
    }

    #[tokio::test]
    async fn a_refused_pull_is_classified_from_gits_own_output() {
        let error = ApiError::Git(GitServiceError::GitCLI(GitCliError::CommandFailed(
            "error: Your local changes to the following files would be overwritten by merge:\n\tf"
                .into(),
        )));
        let (status, body) = body(error.into_response()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["git"], "worktree_dirty");
    }

    #[tokio::test]
    async fn an_unclassified_git_error_keeps_only_its_message() {
        let error = ApiError::Git(GitServiceError::GitCLI(GitCliError::CommandFailed(
            "fatal: refusing to merge unrelated histories".into(),
        )));
        assert_eq!(
            body(error.into_response()).await,
            (
                StatusCode::BAD_REQUEST,
                serde_json::json!({"error": {
                    "message": "git command failed: fatal: refusing to merge unrelated histories"
                }})
            )
        );
    }

    #[tokio::test]
    async fn a_fork_without_commits_refuses_its_rebase_as_a_named_failure() {
        let (status, body) =
            body(ApiError::Runtime(RuntimeError::RebaseWouldDiscardForkAnchor).into_response())
                .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["git"], "fork_has_no_commits");
    }
}
