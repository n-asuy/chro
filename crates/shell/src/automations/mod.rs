//! Scheduled automations: a prompt chro sends to an agent on a schedule, each
//! run a turn in a session (docs/20261129_automations-design.md). These
//! modules are the UI's pure rules; the shell renders and drives them.

pub(crate) mod draft;
pub(crate) mod format;
pub(crate) mod list;
pub(crate) mod read;
pub(crate) mod session_prompt;
pub(crate) mod store;
pub(crate) mod timeline;
pub(crate) mod timezones;
