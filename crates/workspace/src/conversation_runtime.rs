//! Binds chat sessions to the workspace: coalesces transcript saves and
//! projects transcript events into view-ready state. The provider runtime
//! itself lives in the `chat-core` crate; this is the workspace-side coordination.

pub mod projector;
pub mod save_coalescer;
pub mod service;

pub use projector::TranscriptProjection;
pub use save_coalescer::SaveCoalescer;
pub use service::ConversationRuntime;
