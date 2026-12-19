use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Pool, Sqlite};
use ts_rs::TS;
use uuid::Uuid;

use crate::slug::generate_slug;

/// `app_meta` key holding the ids of every project that backs general-purpose
/// ("scratch") chats, as a JSON array of UUID strings.
///
/// Identity is persisted here instead of being re-derived by comparing
/// `git_repo_path` against the current chats root: the database is shared
/// across builds whose chats roots differ, so a path comparison flips the flag
/// depending on which build happens to be running. Kept in `app_meta` rather
/// than a new column so older binaries sharing this database keep booting
/// (their migrator rejects unknown applied migrations).
const GENERAL_PROJECT_IDS_KEY: &str = "general_project_ids";

/// Project record
///
/// Represents a project with its git repository and associated scripts.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, TS)]
#[ts(export, export_to = "project-record.ts")]
pub struct ProjectRecord {
    pub id: Uuid,
    pub slug: Option<String>,
    pub name: String,
    pub git_repo_path: String,
    pub setup_script: Option<String>,
    pub dev_script: Option<String>,
    pub cleanup_script: Option<String>,
    pub copy_files: Option<String>,
    pub badge_color: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A project [`ProjectRecord::ensure_with_name_hint`] found or registered.
#[derive(Debug, Clone)]
pub struct EnsuredProject {
    pub project: ProjectRecord,
    /// Whether this call inserted the row (rather than finding it).
    pub created: bool,
}

/// Preset palette names the client resolves to theme-aware CSS variables.
/// Stored verbatim so a preset keeps adapting to light/dark; custom picks are
/// stored as concrete hex instead.
const BADGE_COLOR_PRESETS: [&str; 9] = [
    "neutral", "red", "orange", "amber", "green", "teal", "blue", "purple", "pink",
];

/// Normalize a user-supplied badge color.
///
/// Accepts a preset palette name (stored verbatim) or 3-/6-digit hex with or
/// without the leading `#` (canonicalized to `#rrggbb`). Anything else is
/// rejected with `None` so callers can return a bad request.
pub fn normalize_badge_color(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if BADGE_COLOR_PRESETS.contains(&trimmed) {
        return Some(trimmed.to_string());
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.chars().all(|character| character.is_ascii_hexdigit()) {
        return None;
    }
    let expanded = match hex.len() {
        3 => hex
            .chars()
            .flat_map(|character| [character, character])
            .collect::<String>(),
        6 => hex.to_string(),
        _ => return None,
    };
    Some(format!("#{}", expanded.to_ascii_lowercase()))
}

impl ProjectRecord {
    /// Create a new project record
    pub fn new(name: impl Into<String>, git_repo_path: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            slug: Some(generate_slug()),
            name: name.into(),
            git_repo_path: git_repo_path.into(),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Set or clear the badge color. Callers must pass an already-normalized
    /// value (see [`normalize_badge_color`]); `None` removes the color.
    pub async fn set_badge_color(
        pool: &Pool<Sqlite>,
        id: Uuid,
        badge_color: Option<&str>,
    ) -> Result<Self, sqlx::Error> {
        sqlx::query(
            "UPDATE project_records SET badge_color = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(badge_color)
        .bind(id)
        .execute(pool)
        .await?;
        Self::get(pool, id).await
    }

    /// Fetch a project by its primary key, returning a row-not-found error if missing.
    pub async fn get(pool: &Pool<Sqlite>, id: Uuid) -> Result<Self, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM project_records WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
    }

    /// Look up a project id by repository path.
    pub async fn find_id_by_git_repo_path(
        pool: &Pool<Sqlite>,
        git_repo_path: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM project_records WHERE git_repo_path = ?")
            .bind(git_repo_path)
            .fetch_optional(pool)
            .await
    }

    /// Fetch a project by repository path if it exists.
    pub async fn find_by_git_repo_path(
        pool: &Pool<Sqlite>,
        git_repo_path: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM project_records WHERE git_repo_path = ?")
            .bind(git_repo_path)
            .fetch_optional(pool)
            .await
    }

    /// Ensure a project exists for the repository path, creating it if
    /// necessary, and say which happened.
    pub async fn ensure_with_name_hint(
        pool: &Pool<Sqlite>,
        git_repo_path: &str,
        name_hint: Option<&str>,
    ) -> Result<EnsuredProject, sqlx::Error> {
        if let Some(existing) = Self::find_by_git_repo_path(pool, git_repo_path).await? {
            return Ok(EnsuredProject {
                project: existing,
                created: false,
            });
        }

        let resolved_name = name_hint
            .and_then(|value| {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            })
            .unwrap_or_else(|| Self::infer_name_from_path(git_repo_path));

        let project = ProjectRecord::new(resolved_name, git_repo_path.to_string());
        project.insert(pool).await?;
        Ok(EnsuredProject {
            project,
            created: true,
        })
    }

    /// Persist the project row with every column as given.
    pub async fn insert<'e, E>(&self, executor: E) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "INSERT INTO project_records (id, slug, name, git_repo_path, setup_script, dev_script, cleanup_script, copy_files, badge_color, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(&self.slug)
        .bind(&self.name)
        .bind(&self.git_repo_path)
        .bind(&self.setup_script)
        .bind(&self.dev_script)
        .bind(&self.cleanup_script)
        .bind(&self.copy_files)
        .bind(&self.badge_color)
        .bind(self.created_at)
        .bind(self.updated_at)
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Fetch a project by slug.
    pub async fn find_by_slug(
        pool: &Pool<Sqlite>,
        slug: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM project_records WHERE slug = ?")
            .bind(slug)
            .fetch_optional(pool)
            .await
    }

    /// Return every project, ordered by name ascending.
    ///
    /// Backs the cross-project inbox, which resolves task `project_id`s to
    /// human-friendly project names without requiring each project to be open.
    pub async fn list_all(pool: &Pool<Sqlite>) -> Result<Vec<Self>, sqlx::Error> {
        sqlx::query_as::<_, Self>("SELECT * FROM project_records ORDER BY name ASC")
            .fetch_all(pool)
            .await
    }

    /// Fetch a project by either UUID string or slug.
    /// Tries UUID parse first, falls back to slug lookup.
    pub async fn get_by_identifier(
        pool: &Pool<Sqlite>,
        identifier: &str,
    ) -> Result<Self, sqlx::Error> {
        if let Ok(uuid) = Uuid::parse_str(identifier) {
            return Self::get(pool, uuid).await;
        }
        Self::find_by_slug(pool, identifier)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// Ids of every project that backs general-purpose ("scratch") chats.
    /// Unparseable entries are ignored rather than failing the whole read.
    pub async fn general_project_ids(pool: &Pool<Sqlite>) -> Result<HashSet<Uuid>, sqlx::Error> {
        let raw = sqlx::query_scalar::<_, String>("SELECT value FROM app_meta WHERE key = ?")
            .bind(GENERAL_PROJECT_IDS_KEY)
            .fetch_optional(pool)
            .await?;
        let Some(raw) = raw else {
            return Ok(HashSet::new());
        };
        let entries: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
        Ok(entries
            .iter()
            .filter_map(|entry| Uuid::parse_str(entry).ok())
            .collect())
    }

    /// Mark a project as backing general-purpose chats. Idempotent, and atomic
    /// per statement so concurrent registrations cannot drop each other.
    /// Returns whether the project was not registered before.
    pub async fn register_general_project(
        pool: &Pool<Sqlite>,
        id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query("INSERT INTO app_meta (key, value) VALUES (?, json_array()) ON CONFLICT(key) DO NOTHING")
            .bind(GENERAL_PROJECT_IDS_KEY)
            .execute(pool)
            .await?;
        let registered = sqlx::query(
            "UPDATE app_meta SET value = json_insert(value, '$[#]', ?2)
             WHERE key = ?1
               AND NOT EXISTS (SELECT 1 FROM json_each(app_meta.value) WHERE json_each.value = ?2)",
        )
        .bind(GENERAL_PROJECT_IDS_KEY)
        .bind(id.to_string())
        .execute(pool)
        .await?
        .rows_affected();
        Ok(registered > 0)
    }

    /// Register chats-root rows created before the registry existed: every
    /// build keyed its hidden "General" project on its own chats directory, so
    /// a shared database accumulates one such row per checkout. All of them
    /// are general; recognizing them is what keeps their chats in the Chats
    /// section instead of surfacing as a project named "General".
    pub async fn adopt_legacy_general_projects(pool: &Pool<Sqlite>) -> Result<(), sqlx::Error> {
        for project in Self::list_all(pool).await? {
            let is_chats_root = Path::new(&project.git_repo_path)
                .file_name()
                .is_some_and(|name| name == "chats");
            if project.name == "General" && is_chats_root {
                Self::register_general_project(pool, project.id).await?;
            }
        }
        Ok(())
    }

    /// Derive a human-friendly name from a repository path.
    pub fn infer_name_from_path(path: &str) -> String {
        Path::new(path)
            .file_name()
            .and_then(|os| os.to_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(path)
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_project_creation() {
        let project = ProjectRecord::new("test-project", "/path/to/repo");
        assert_eq!(project.name, "test-project");
        assert_eq!(project.git_repo_path, "/path/to/repo");
        assert!(project.setup_script.is_none());
        assert!(project.badge_color.is_none());
    }

    #[test]
    fn normalize_badge_color_accepts_hex_forms() {
        assert_eq!(normalize_badge_color("#8A6AD2").as_deref(), Some("#8a6ad2"));
        assert_eq!(normalize_badge_color("8a6ad2").as_deref(), Some("#8a6ad2"));
        assert_eq!(normalize_badge_color("#fa0").as_deref(), Some("#ffaa00"));
        assert_eq!(
            normalize_badge_color("  #45a49b ").as_deref(),
            Some("#45a49b")
        );
    }

    #[test]
    fn normalize_badge_color_accepts_preset_names() {
        assert_eq!(normalize_badge_color("teal").as_deref(), Some("teal"));
        assert_eq!(normalize_badge_color(" purple ").as_deref(), Some("purple"));
    }

    #[test]
    fn normalize_badge_color_rejects_garbage() {
        for invalid in [
            "",
            "#",
            "#12",
            "#12345",
            "#1234567",
            "crimson",
            "#ggg",
            "rgb(1,2,3)",
        ] {
            assert_eq!(normalize_badge_color(invalid), None, "input: {invalid}");
        }
    }

    async fn migrated_pool() -> Pool<Sqlite> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn badge_color_roundtrip() {
        let pool = migrated_pool().await;
        let project = ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap()
            .project;
        assert!(project.badge_color.is_none());

        let updated = ProjectRecord::set_badge_color(&pool, project.id, Some("#8a6ad2"))
            .await
            .unwrap();
        assert_eq!(updated.badge_color.as_deref(), Some("#8a6ad2"));

        let cleared = ProjectRecord::set_badge_color(&pool, project.id, None)
            .await
            .unwrap();
        assert!(cleared.badge_color.is_none());
    }

    #[tokio::test]
    async fn ensuring_says_whether_it_registered_the_project() {
        let pool = migrated_pool().await;
        let first = ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", None)
            .await
            .unwrap();
        let again = ProjectRecord::ensure_with_name_hint(&pool, "/tmp/repo", Some("Other"))
            .await
            .unwrap();
        assert!(first.created);
        assert!(!again.created);
        assert_eq!(again.project.id, first.project.id);
    }

    #[tokio::test]
    async fn general_registry_roundtrip_is_idempotent() {
        let pool = migrated_pool().await;
        assert!(ProjectRecord::general_project_ids(&pool)
            .await
            .unwrap()
            .is_empty());

        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        assert!(ProjectRecord::register_general_project(&pool, first)
            .await
            .unwrap());
        assert!(!ProjectRecord::register_general_project(&pool, first)
            .await
            .unwrap());
        assert!(ProjectRecord::register_general_project(&pool, second)
            .await
            .unwrap());

        let ids = ProjectRecord::general_project_ids(&pool).await.unwrap();
        assert_eq!(ids, HashSet::from([first, second]));

        let raw: String = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(GENERAL_PROJECT_IDS_KEY)
            .fetch_one(&pool)
            .await
            .unwrap();
        let entries: Vec<String> = serde_json::from_str(&raw).unwrap();
        assert_eq!(entries.len(), 2, "double registration must not duplicate");
    }

    #[tokio::test]
    async fn adopting_legacy_rows_flags_only_chats_roots_named_general() {
        let pool = migrated_pool().await;
        let orig = ProjectRecord::ensure_with_name_hint(
            &pool,
            "/checkouts/a/crates/config/../../dev_assets/chats",
            Some("General"),
        )
        .await
        .unwrap()
        .project;
        let gpui = ProjectRecord::ensure_with_name_hint(
            &pool,
            "/checkouts/b/dev_assets/chats",
            Some("General"),
        )
        .await
        .unwrap()
        .project;
        let repo = ProjectRecord::ensure_with_name_hint(&pool, "/work/repo", None)
            .await
            .unwrap()
            .project;
        let decoy =
            ProjectRecord::ensure_with_name_hint(&pool, "/work/general-repo", Some("General"))
                .await
                .unwrap()
                .project;

        ProjectRecord::adopt_legacy_general_projects(&pool)
            .await
            .unwrap();
        ProjectRecord::adopt_legacy_general_projects(&pool)
            .await
            .unwrap();

        let ids = ProjectRecord::general_project_ids(&pool).await.unwrap();
        assert_eq!(ids, HashSet::from([orig.id, gpui.id]));
        assert!(!ids.contains(&repo.id));
        assert!(!ids.contains(&decoy.id));
    }
}
