//! Agent integration: the hook server, run lifecycle, session discovery, and
//! notifications.
//!
//! Reproduces the reconstructed `sc_agent` design. The hook server is a small
//! local HTTP endpoint coding agents post lifecycle events to; it starts after
//! the first window, never before.

pub mod hook_server;
pub mod lifecycle_coordinator;
pub mod notification_platform;
pub mod notifications;
pub mod session_discovery;

pub use hook_server::{HookEvent, HookServer};
pub use lifecycle_coordinator::{AgentLifecycle, AgentRunState};
pub use notification_platform::{LoggingNotifier, NotificationPlatform};
pub use notifications::Notification;
pub use session_discovery::{DiscoveredSession, SessionDiscovery};
