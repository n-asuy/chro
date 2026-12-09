use crate::{ExecutionEventStream, ExecutionStartParams};
use async_trait::async_trait;
use diff_stream::DiffStreamError;
use futures::stream::BoxStream;
use log_types::LogEntry;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ContainerError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Git(#[from] git::GitServiceError),
    #[error(transparent)]
    Worktree(#[from] worktree::WorktreeError),
    #[error("task run not found: {0}")]
    TaskRunNotFound(Uuid),
    #[error("execution already running for task run {0}")]
    ExecutionAlreadyRunning(Uuid),
    #[error("execution not running for task run {0}")]
    ExecutionNotRunning(Uuid),
    #[error("bad request: {0}")]
    BadRequest(&'static str),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Diff(#[from] DiffStreamError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

#[allow(
    clippy::double_must_use,
    reason = "async_trait generates must_use on an already must-use boxed future"
)]
#[async_trait]
pub trait ContainerService: Send + Sync {
    async fn start_execution(&self, params: ExecutionStartParams) -> Result<(), ContainerError>;

    async fn cancel_execution(&self, task_run_id: Uuid) -> Result<(), ContainerError>;

    /// Drop the in-memory state of a run that will not execute: its session
    /// was deleted, or its provisioning failed. Streams following its log end;
    /// the log file stays on disk.
    async fn release_task_run(&self, task_run_id: Uuid);

    async fn execution_event_stream(
        &self,
        task_run_id: Uuid,
    ) -> Result<ExecutionEventStream, ContainerError>;

    async fn cleanup_orphan_executions(&self) -> Result<(), ContainerError>;

    async fn stream_diff_scoped(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
        _scope: log_types::DiffScope,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        self.stream_diff(task_run_id, stats_only).await
    }

    async fn stream_diff(
        &self,
        task_run_id: Uuid,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError>;
}
