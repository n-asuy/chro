//! Chat / coding-agent presentation model.
//!
//! Provider discovery and the transcript model are separate from rendering
//! (the GPUI surface is in `chat-view`). Authoritative task, run, session, and
//! transcript state stays in the original backend sidecar and reaches the app
//! through `backend-client`; this crate deliberately has no persistence layer.

pub mod model;
pub mod providers;

pub use model::{ChatSessionId, Message, ModelId, Role, TranscriptDoc};
pub use providers::{ProviderDescriptor, ProviderRegistry};
pub use settings::ProviderKind;
