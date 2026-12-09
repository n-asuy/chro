//! Transcript data model. Framework-independent; persisted as JSON.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChatSessionId(pub Uuid);

impl ChatSessionId {
    pub fn new() -> Self {
        ChatSessionId(Uuid::new_v4())
    }
}

impl Default for ChatSessionId {
    fn default() -> Self {
        Self::new()
    }
}

/// Model identifier, e.g. `claude-opus-4-8` or `gpt-5-codex`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

/// A whole normalized conversation presentation document.
///
/// The `schema` marker keeps serialized fixtures forward-compatible. It is not
/// an authoritative domain record; persisted task/run/session truth is owned
/// by the original backend sidecar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptDoc {
    pub schema: u32,
    pub messages: Vec<Message>,
}

impl Default for TranscriptDoc {
    fn default() -> Self {
        Self {
            schema: 1,
            messages: Vec::new(),
        }
    }
}

impl TranscriptDoc {
    pub fn push(&mut self, role: Role, content: impl Into<String>) {
        self.messages.push(Message {
            role,
            content: content.into(),
        });
    }
}
