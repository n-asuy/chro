//! Automations: a prompt chro sends to an agent on a schedule or when an
//! external event arrives (a Slack mention, a Linear assignment, a GitHub
//! event, a signed webhook), each run a turn in a session
//! (docs/20261129_automations-design.md). These modules are the UI's pure
//! rules and its client for the configured routes; the shell renders and
//! drives them.

pub(crate) mod client;
pub(crate) mod draft;
pub(crate) mod format;
pub(crate) mod intake;
pub(crate) mod list;
pub(crate) mod read;
pub(crate) mod session_prompt;
pub(crate) mod store;
pub(crate) mod timeline;
pub(crate) mod timezones;
