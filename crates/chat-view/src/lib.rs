//! Task-scoped conversation state for agent sessions. The provider runtime
//! lives in the `chat-core` crate and the rendering lives in the host shell;
//! this crate owns the transcript cache both sides read.

pub mod conversation;

pub use conversation::{ConversationModel, ConversationProjection};
