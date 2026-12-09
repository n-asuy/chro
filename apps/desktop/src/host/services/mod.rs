//! Desktop-owned service hosting: the managed backend process and each
//! window's attachment to it, the agent hook listener, the local operator API
//! bridge, scoped task supervision and native media helpers.
//!
//! The service drivers themselves are shared UI (`::shell::services`); this
//! tree only hosts them.

mod hooks;
mod operator_api;
mod supervisor;

pub use supervisor::{BackendBroker, RuntimeServices};
