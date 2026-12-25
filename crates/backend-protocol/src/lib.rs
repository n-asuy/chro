//! Transport-independent backend models, stream events and JSON-patch reducers.

pub mod app_events;
pub mod client;
pub mod cloud;
pub mod conversation_model;
pub mod diff_stream;
pub mod document;
pub mod frame;
pub mod identity;
pub mod nav;
pub mod questions;
pub mod repo_events;
pub mod status;
pub mod stream;
pub mod types;

pub use app_events::AppEventStreamEvent;
pub use client::{GitScope, PathProbeScope, WorkspaceScope};
pub use cloud::{CloudResolution, CloudResultChoice, CloudWaitingResult, ExecutionLocation};
pub use conversation_model::{
    display_entries_from_log_document, flatten_conversation_entries, group_conversation_entries,
    segment_conversation_entries, step_entry_summary, unloaded_historic_runs, ActionType,
    CommandExitStatus, CommandRunResult, ConversationGroup, ConversationSegment, DisplayEntry,
    DisplayEntryKind, FileChange, NormalizedEntry, NormalizedEntryError, NormalizedEntryType,
    RunConversationState, TodoItem, ToolResult, ToolResultValueType,
    ToolStatus as NormalizedToolStatus,
};
pub use diff_stream::{run_diffs_from_document, MAX_INLINE_DIFF_BYTES};
pub use document::PatchDocument;
pub use nav::relative_time;
pub use questions::{split_recommended, TimeLeft};
pub use repo_events::{
    is_remote_tracking_ref, ref_names_branch, repo_event_matches, RepoEventFilter,
    RepoEventStreamEvent, WORKING_TREE_GIT_KINDS,
};
pub use server_contract::*;
pub use status::{BackendHandle, BackendPhase, BackendStatusSnapshot};
pub use stream::StreamEvent;
