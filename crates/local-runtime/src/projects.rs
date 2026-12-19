//! Project writes. Every open window holds the project list, so each write
//! that changes what the list shows raises [`UiEventKind::ProjectsChanged`]
//! once it has committed; windows reload the list on it.

use db::models::ProjectRecord;
use log_types::UiEventKind;
use uuid::Uuid;

use crate::{LocalRuntime, RuntimeError};

impl LocalRuntime {
    /// The project at `git_repo_path`, registered under `name_hint` (or the
    /// folder's name) when it is new.
    pub async fn ensure_project(
        &self,
        git_repo_path: &str,
        name_hint: Option<&str>,
    ) -> Result<ProjectRecord, sqlx::Error> {
        let ensured =
            ProjectRecord::ensure_with_name_hint(self.db.pool(), git_repo_path, name_hint).await?;
        if ensured.created {
            self.projects_changed();
        }
        Ok(ensured.project)
    }

    /// The hidden "General" project behind general-purpose ("scratch")
    /// chats, keyed on the chats root and recorded in the general-project
    /// registry. Idempotent: repeated calls return the same project.
    pub async fn ensure_general_project(&self) -> Result<ProjectRecord, RuntimeError> {
        let chats_root = self.chats_root();
        tokio::fs::create_dir_all(&chats_root)
            .await
            .map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "failed to create chats root {}: {error}",
                        chats_root.display()
                    ),
                )
            })?;
        let pool = self.db.pool();
        let ensured = ProjectRecord::ensure_with_name_hint(
            pool,
            &chats_root.to_string_lossy(),
            Some("General"),
        )
        .await?;
        // Announce the project only once it is registered as general, so no
        // window lists it as a repository in between.
        let registered = ProjectRecord::register_general_project(pool, ensured.project.id).await?;
        if ensured.created || registered {
            self.projects_changed();
        }
        Ok(ensured.project)
    }

    /// Set or clear a project's badge color; `badge_color` is already
    /// normalized (see [`db::models::normalize_badge_color`]).
    pub async fn set_project_badge_color(
        &self,
        id: Uuid,
        badge_color: Option<&str>,
    ) -> Result<ProjectRecord, sqlx::Error> {
        let project = ProjectRecord::set_badge_color(self.db.pool(), id, badge_color).await?;
        self.projects_changed();
        Ok(project)
    }

    fn projects_changed(&self) {
        self.events
            .emit_ui_event(UiEventKind::ProjectsChanged, None);
    }
}
