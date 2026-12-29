//! The pure rules the desktop, the phone and the server share.
//!
//! Each module is a function of its inputs: no UI framework, no async
//! runtime, no I/O. Every client links this crate, so a rule changes in one
//! place and every client follows; `vectors/*.json` pins each rule's answers
//! so a change is deliberate.

pub mod approval_rules;
pub mod flags;
pub mod line_diff;
pub mod palette;
pub mod plugins;
pub mod prompt_markup;
pub mod queue;
pub mod voice_level;
