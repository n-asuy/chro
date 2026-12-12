//! Document names, frontmatter, editable text and reconciliation without a UI.
//!
//! These models are shared by editors, file indexes and metadata consumers.
//! Native rendering and interaction belong to `editor-view`.

pub mod frontmatter;
pub mod name;

mod buffer;
mod text_merge;
pub use buffer::{
    AutosaveCoordinator, BufferError, ExternalChange, SaveRequest, TextBuffer, TextSelection,
    AUTOSAVE_DELAY_MS,
};
pub use text_merge::merge_text_changes;
