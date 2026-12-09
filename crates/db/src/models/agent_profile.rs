use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use sqlx::{FromRow, Pool, Sqlite};
use ts_rs::TS;
use uuid::Uuid;

/// Agent profile (human or LLM agent)
///
/// Represents an agent that can work on tasks, including both human users
/// and AI assistants.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, TS)]
#[ts(export, export_to = "agent-profile.ts")]
pub struct AgentProfile {
    pub id: Uuid,
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub agent_type: String,
    #[ts(type = "Record<string, unknown> | null")]
    pub capabilities: Option<JsonValue>,
    pub owner_user_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AgentProfile {
    /// Create a new human agent profile
    pub fn new_human(owner_user_id: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            provider: None,
            model: None,
            agent_type: "human".to_string(),
            capabilities: None,
            owner_user_id: Some(owner_user_id.into()),
            created_at: now,
            updated_at: now,
        }
    }

    /// Create a new LLM agent profile
    pub fn new_llm(
        provider: impl Into<String>,
        model: impl Into<String>,
        capabilities: Option<JsonValue>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            provider: Some(provider.into()),
            model: Some(model.into()),
            agent_type: "llm".to_string(),
            capabilities,
            owner_user_id: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// The profile every desktop session runs under, created at `at`.
    pub fn default_desktop(at: DateTime<Utc>) -> Self {
        Self {
            id: Self::DEFAULT_DESKTOP_ID,
            provider: Some("anthropic".to_string()),
            model: Some("claude-desktop".to_string()),
            agent_type: "llm".to_string(),
            capabilities: None,
            owner_user_id: None,
            created_at: at,
            updated_at: at,
        }
    }

    /// Id of [`AgentProfile::default_desktop`].
    pub const DEFAULT_DESKTOP_ID: Uuid = Uuid::from_u128(0x42);

    /// Persist the profile row with every column as given.
    pub async fn insert<'e, E>(&self, executor: E) -> Result<(), sqlx::Error>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        sqlx::query(
            "INSERT INTO agent_profiles (id, provider, model, type, capabilities, owner_user_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(&self.provider)
        .bind(&self.model)
        .bind(&self.agent_type)
        .bind(&self.capabilities)
        .bind(&self.owner_user_id)
        .bind(self.created_at)
        .bind(self.updated_at)
        .execute(executor)
        .await?;
        Ok(())
    }

    /// Ensure the default desktop agent profile exists and return its id.
    pub async fn ensure_default_desktop_profile(pool: &Pool<Sqlite>) -> Result<Uuid, sqlx::Error> {
        let id = Self::DEFAULT_DESKTOP_ID;
        let exists =
            sqlx::query_scalar::<_, i64>("SELECT 1 FROM agent_profiles WHERE id = ? LIMIT 1")
                .bind(id)
                .fetch_optional(pool)
                .await?
                .is_some();

        if !exists {
            Self::default_desktop(Utc::now()).insert(pool).await?;
        }

        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_human_agent_creation() {
        let agent = AgentProfile::new_human("user123");
        assert_eq!(agent.agent_type, "human");
        assert_eq!(agent.owner_user_id, Some("user123".to_string()));
        assert!(agent.provider.is_none());
    }

    #[test]
    fn test_llm_agent_creation() {
        let agent = AgentProfile::new_llm("anthropic", "claude-3", None);
        assert_eq!(agent.agent_type, "llm");
        assert_eq!(agent.provider, Some("anthropic".to_string()));
        assert_eq!(agent.model, Some("claude-3".to_string()));
    }
}
