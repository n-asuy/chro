//! Desktop-owned service hosting: the managed backend process and each
//! window's attachment to it, and the local operator API with the registry
//! of windows it reaches.
//!
//! The service drivers themselves are shared UI (`::shell::services`); this
//! tree only hosts them.

pub(crate) mod backend;
pub(crate) mod dictation;
mod operator_api;
mod supervisor;

pub use operator_api::OperatorWindows;
pub(crate) use supervisor::serve_operator_api;
pub use supervisor::{start_at_login, BackendBroker, QuitScope};
