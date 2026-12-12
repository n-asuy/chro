//! GPUI surface for a terminal pane. The headless model lives in the
//! `terminal-core` crate; this renders its observable state and output.
//!
//! The interactive [`TerminalSession`] runs its process through the host's
//! `Terminals` contract (`ui_core::host`), so this crate owns no PTY and
//! builds for every host; a host without PTYs never constructs a session.

pub mod pane;
pub mod session;
pub mod terminal_element;

pub use pane::TerminalPane;
pub use session::TerminalSession;

/// Focus styling supplied by the host for the search field's chrome owner.
pub struct InputFocusStyle(pub fn(gpui::StyleRefinement) -> gpui::StyleRefinement);
impl gpui::Global for InputFocusStyle {}

/// Installed by the host before it opens terminal views. The filesystem path
/// is an opaque persistence key to the view; only the host accesses it.
pub struct TranscriptPersistence(
    pub std::sync::Arc<dyn terminal_core::transcript::TranscriptStore>,
);
impl gpui::Global for TranscriptPersistence {}
