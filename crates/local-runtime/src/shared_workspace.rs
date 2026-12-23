//! A delegate borrows one checkout. Reparenting must not redirect its files.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use db::models::{ProjectRecord, TaskRecord};
use server_contract::{operator::api::DelegateWorkspace, BaseCodingAgent};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};
use uuid::Uuid;

use crate::RuntimeError;

impl crate::TaskService<'_> {
    pub async fn delegated_workspace(
        &self,
        task: Uuid,
    ) -> Result<Option<DelegateWorkspace>, sqlx::Error> {
        Ok(SharedWorkspace::load(self.pool(), task).await?.map(|s| {
            if s.read_only {
                DelegateWorkspace::Same
            } else {
                DelegateWorkspace::SameEdit
            }
        }))
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct SharedWorkspace {
    pub path: String,
    pub branch: String,
    pub read_only: bool,
}

impl SharedWorkspace {
    pub async fn load(pool: &SqlitePool, task: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as("SELECT path, branch, read_only FROM shared_delegations WHERE task_id = ?")
            .bind(task)
            .fetch_optional(pool)
            .await
    }

    pub fn validate(
        &self,
        git: &git::GitService,
        project: &ProjectRecord,
        task: &TaskRecord,
    ) -> Result<(), RuntimeError> {
        let path = Path::new(&self.path);
        let registered = git
            .worktree_for_branch(Path::new(&project.git_repo_path), &self.branch)
            .and_then(|p| p.canonicalize().ok());
        if task.worktree_deleted
            || task.worktree_path.as_deref() != Some(self.path.as_str())
            || !git.is_repository(path)
            || registered.is_none()
            || registered != path.canonicalize().ok()
        {
            return Err(RuntimeError::BadRequest(
                "shared checkout is missing or has changed branch",
            ));
        }
        Ok(())
    }

    pub fn validate_agent(&self, agent: BaseCodingAgent) -> Result<(), RuntimeError> {
        if self.read_only && agent != BaseCodingAgent::Codex {
            return Err(RuntimeError::BadRequest(
                "read-only shared delegation requires Codex; use --agent codex",
            ));
        }
        Ok(())
    }
}

/// Ordinary turns keep their existing concurrency. A delegated editor takes
/// the exclusive side, waiting for prior turns (including auto-commit) and
/// holding later writers back. Sandboxed reviews need no permit.
#[derive(Default)]
pub(crate) struct CheckoutGates(Mutex<HashMap<PathBuf, Weak<RwLock<()>>>>);

pub(crate) enum Permit {
    Ordinary { _guard: OwnedRwLockReadGuard<()> },
    Editor { _guard: OwnedRwLockWriteGuard<()> },
}

impl CheckoutGates {
    pub async fn enter(&self, path: &Path, editor: bool) -> Permit {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let gate = {
            let mut gates = self.0.lock().await;
            gates.retain(|_, gate| gate.strong_count() > 0);
            gates.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
                let gate = Arc::new(RwLock::new(()));
                gates.insert(key, Arc::downgrade(&gate));
                gate
            })
        };
        if editor {
            Permit::Editor {
                _guard: gate.write_owned().await,
            }
        } else {
            Permit::Ordinary {
                _guard: gate.read_owned().await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[tokio::test]
    async fn shared_editor_waits_for_the_writer_and_blocks_later_writers_only_in_its_checkout() {
        let gates = CheckoutGates::default();
        let dir = tempfile::tempdir().unwrap();
        let parent = gates.enter(dir.path(), false).await;
        let mut child = Box::pin(gates.enter(dir.path(), true));
        assert!(child.as_mut().now_or_never().is_none());
        let other = tempfile::tempdir().unwrap();
        assert!(gates.enter(other.path(), true).now_or_never().is_some());
        drop(parent);
        let editor = child.await;
        assert!(gates.enter(dir.path(), false).now_or_never().is_none());
        assert!(gates.enter(dir.path(), true).now_or_never().is_none());
        drop(editor);
        assert!(gates.enter(dir.path(), false).now_or_never().is_some());
    }
}
