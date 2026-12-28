//! Native workspace shell. Every visible tab, dock, title, conversation, and
//! backend state is projected from live or persisted state; this module contains
//! no product-data fixtures.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ::workspace::{
    build_palette_sections, BrowserViewId, DropEdge, NavigationEntry, OpenTabOptions,
    PaletteCommand, PaletteItem, PaletteProject, PaletteSection, PaletteSession, PaneId, PaneLeaf,
    PaneNode, PaneSplit, RightDockPanel, SplitDirection, SplitId, Tab, TabId, TabKind, TabPatch,
    WorkspaceState, WorkspaceUiState,
};
use backend_protocol::{
    BaseCodingAgent, BranchInfo, DecorationStatus, ExecutorProfileId, ImageResponse,
    ImageUploadMultipart, ProjectSearchResult, ReasoningEffort, SkillSummary, SpeedMode, TaskId,
    TaskStatus, UpdateEditorConfigRequest, UpdateNotificationConfigRequest,
};
use fluid_ui::{Badge, BadgeColor, TextInput};
use futures::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    anchored, canvas, deferred, div, list, px, relative, size, Animation, AnimationExt as _,
    AnyElement, AnyView, AnyWindowHandle, App, Bounds, ClickEvent, ClipboardItem, Context,
    CursorStyle, Div, Entity, ExternalPaths, FocusHandle, Focusable, FontStyle, HighlightStyle,
    Image as GpuiImage, ImageFormat, KeyDownEvent, Keystroke, ListAlignment, ListOffset, ListState,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathPromptOptions,
    Pixels, Point, ScrollEvent, ScrollHandle, SharedString, StrikethroughStyle, StyledImage,
    StyledText, Subscription, Task, Transformation, WeakEntity, Window, WindowAppearance,
};
use ui_core::host::Tick;
use ui_core::i18n::{Locale, MessageKey as M, TranslationKey as T};
use uuid::Uuid;

use self::host::ShellHost;
use self::session_menu::{
    SessionMenu, SessionMenuAnchor, SessionMenuCommand, SessionMenuItem, SessionSubmenu,
};
use self::workspace::{WorkspaceChanges, WorkspaceStore};
use crate::approval_ui::{
    approved_response, denied_response, mcp_response, pending_prompt as pending_approval_prompt,
    question_tool_presentation, ApprovalPrompt, GuardedRequest, McpDecision, QuestionAction,
    QuestionFlow, QuestionToolPresentation, QUESTIONS_SKIPPED_MESSAGE,
};
use crate::deep_link::DeepLinkTarget;
use crate::document_selection::{DocumentParent as _, DocumentScope};
use crate::drafts::{storage_key, PromptPart, StoredPromptDraft};
use crate::feedback::FeedbackCategory;
use crate::files_state::{
    ancestor_relative_paths, context_file_selection_paths, default_new_entry_name,
    duplicate_entry_path, initial_file_content, normalize_file_operation_paths,
    parent_relative_path, plan_internal_file_drop, unique_external_file_name,
    visible_file_range_paths, FileDocumentState, FileResourceKey, InternalFileDropMode,
    NewFileKind, ProjectSearchState, SearchSort, VisibleFileRow, WorkspaceTree, WorkspaceTreeState,
};
use crate::hydration::HydrationState;
use crate::icons::{agent_logo, icon, open_in_app_icon};
use crate::input_chrome::{input_chrome, search_header, text_field};
use crate::mermaid::{render_mermaid, MermaidDiagram};
use crate::metrics::LaunchMetrics;
use crate::motion::{
    PopupSide, Select, SurfaceListener as _, SurfaceMotionExt as _, SurfaceStore, DIALOG_DURATION,
    POPUP_DURATION,
};
use crate::palette as p;
use crate::persistence;
use crate::prompt_input::{PromptInlineAtom, PromptInput};
use crate::review_state::{ReviewLiveDiffState, ReviewLoadState, ReviewOperation, ReviewStore};
use crate::runtime_options::{self, ModelOption};
use crate::search_suggestions::SearchSuggestion;
use crate::services::{
    ApiCommand, ApiSnapshot, AppearanceConfigState, BackendState, CbaseInvalidation,
    CbasePersistLoadRequest, CbasePersistResult, CbasePropertyMutationResult,
    CbaseQueryLoadRequest, CbaseQueryResult, CliStatusState, ComposerSuggestionKind,
    ComposerSuggestionRequest, ConversationStreamState, EditorConfigState, EditorLinkSearchResult,
    ExecutorCatalogState, ExecutorInstallStatusState, ExecutorProfileUpdateState,
    ExternalImportFile, FeatureFlagsRequest, FeatureFlagsResult, GalleryResult,
    GalleryVideoThumbnailResult, ImageMetadataState, ImageUploadTarget, McpConfigRequest,
    McpConfigResult, McpSaveRequest, McpSaveResult, McpStatusRequest, McpStatusResult,
    MergeSettingsRequest, MergeSettingsResult, MergeSettingsSaveRequest, MergeSettingsSaveResult,
    NotificationConfigState, OpenDocumentInvalidation, PendingApprovalResponse, PendingImageUpload,
    PiCredentialMutationKind, PiCredentialMutationRequest, PiCredentialMutationResult,
    PiCredentialsRequest, PiCredentialsResult, PreferencesState, ProjectBranchesRequest,
    ProjectBranchesResult, PromptCancelRequest, PromptDispatchResult, PromptDispatchStatus,
    QueuedPrompt, ReviewAction, SessionQueueAction, SharedApiState, SkillsPanelRequest,
    SkillsPanelResult, TaskPreview, TaskPreviewKey, TaskPreviewState, TaskReferencesState,
    TaskRunsState, TaskSessionPreviewState, UiFeedSnapshot, WorkspaceFileOperation,
    WorkspaceFileOperationResult, WorktreeCleanupRequest, WorktreeCleanupResult,
    WorktreeDiagnosticsPayload, WorktreeDiagnosticsRequest, WorktreeDiagnosticsResult,
};
use crate::session_dnd::{
    parse_session_drag_payload, serialize_session_drag_payload, SessionDragPayload,
    SESSION_DRAG_DATA_TYPE,
};
use crate::session_read_state::TaskStatusMarker;
use crate::session_run_state::{
    select_target_run_id, selected_worktree_cleaned, session_error_text, CancelAction,
    SessionActivity, SessionOutcome, SessionProjection,
};
use crate::task_notifications::{SessionNotificationTarget, ShellRoute, TaskNotificationTracker};
use domain_rules::prompt_markup::{parse_context_from_content, ContextEntry, ParsedUserContent};

/// The right-dock search prompt in the desktop baseline. The overview action
/// intentionally keeps the longer localized file-search label.
const FILE_SEARCH_PLACEHOLDER: &str = Locale::En.original_text(T::ComposerSearchPlaceholder);

/// Width of the widest transcript surface: the user card and the composer.
const CONTENT_MAX_WIDTH: f32 = 764.0;
const CONVERSATION_BODY_FONT_SIZE: f32 = 14.0;
const CONVERSATION_BODY_LINE_HEIGHT: f32 = 24.0;
/// Edge session cards keep the body size and tighten only the leading.
const EDGE_CONVERSATION_BODY_LINE_HEIGHT: f32 = 22.0;
/// A fenced code block in the transcript: the smallest type on the prose
/// column, in the monospace family.
const CONVERSATION_CODE_FONT_SIZE: f32 = 12.0;
const CONVERSATION_CODE_LINE_HEIGHT: f32 = 18.0;
/// A Markdown table's grid. Cells are tight and stand their text on a line
/// taller than prose carries, so a wrapped cell reads as two lines of the same
/// table rather than as a box that grew.
const CONVERSATION_TABLE_CELL_PADDING_X: f32 = 11.0;
const CONVERSATION_TABLE_CELL_PADDING_Y: f32 = 5.0;
const CONVERSATION_TABLE_CELL_LINE_HEIGHT: f32 = 26.0;
const CONVERSATION_TABLE_RADIUS: f32 = 9.0;
/// A list item hangs its marker this far inside the prose column, keeps this
/// much air between the marker and the item's text, and draws a bullet this
/// wide. Text therefore starts one marker column (29.5) in.
const CONVERSATION_LIST_INDENT: f32 = 17.0;
const CONVERSATION_LIST_MARKER_GAP: f32 = 7.5;
const CONVERSATION_LIST_BULLET_SIZE: f32 = 5.0;
/// Activity steps (thinking, tool calls) are bare text rows on the prose
/// column: body type size, no card, one row per this pitch.
const ACTIVITY_ROW_HEIGHT: f32 = 28.0;
const ACTIVITY_ROW_LINE_HEIGHT: f32 = 20.0;
/// Space between the "Ran N commands" header and the first step under it.
const ACTIVITY_HEADER_GAP: f32 = 10.0;
/// Space between a step's verb and the summary that follows it. Reads as
/// the word space it stands in for once glyph bearings are added.
const ACTIVITY_VERB_GAP: f32 = 4.0;
/// Space between an activity header's label and its disclosure chevron.
const ACTIVITY_CHEVRON_GAP: f32 = 5.0;
/// Space a step leaves around the detail it discloses.
const ACTIVITY_DETAIL_GAP: f32 = 4.0;
/// Space under a reasoning heading, before its prose. Prose sits in a taller
/// line box than a step row, so it needs a touch more than a header gap to
/// read at the same distance.
const ACTIVITY_PROSE_GAP: f32 = 13.0;
/// Space between the transcript's own blocks: the user card, the work section
/// under it, and the answer.
const ACTIVITY_BLOCK_GAP: f32 = 13.0;
/// A message's actions. The row reserves its height so nothing in it can reach
/// the block above, and everything it holds is centered in that height, so the
/// clearance the reader sees is set by the tallest ink the row carries.
const MESSAGE_ACTIONS_ROW_HEIGHT: f32 = 24.0;
/// Space between a message (the request card or the answer's text) and its
/// actions row. The row's own centering alone leaves the time and icons
/// touching the card's edge.
const MESSAGE_ACTIONS_GAP: f32 = 8.0;
const MESSAGE_ACTIONS_ICON_SIZE: f32 = 13.0;
/// The time a message was sent is a caption beside those icons, not body text:
/// at body size its digits stand taller than the icons and set the clearance.
const MESSAGE_ACTIONS_TIME_FONT_SIZE: f32 = 12.0;
/// The centered time above a request that starts a new stretch of the
/// conversation: a caption a step under body size, in the quiet text color.
const TURN_TIME_FONT_SIZE: f32 = 13.0;
const TURN_TIME_LINE_HEIGHT: f32 = 20.0;
/// An inline code span is set in the monospace face a step under the prose
/// around it, on a rounded pill that the text layout makes room for.
const INLINE_CODE_SCALE: f32 = 0.86;
const INLINE_CODE_HEIGHT_EM: f32 = 1.4;
const INLINE_CODE_PADDING_X: f32 = 5.0;
const INLINE_CODE_RADIUS: f32 = 5.0;
/// Executed commands and their output, in the transcript's terminal card.
const TERMINAL_FONT_SIZE: f32 = 13.0;
const TERMINAL_LINE_HEIGHT: f32 = 18.0;
/// The command line stands a little further off its output than the output
/// lines stand from each other.
const TERMINAL_COMMAND_LINE_HEIGHT: f32 = 20.0;
const TERMINAL_COMMAND_GAP: f32 = 4.0;
const TERMINAL_CARD_PADDING_X: f32 = 11.0;
const TERMINAL_CARD_PADDING_Y: f32 = 6.0;
const TERMINAL_CARD_RADIUS: f32 = 6.0;
// Keep roughly two viewports measured around the transcript: fast trackpad
// gestures encounter already-shaped Markdown instead of measuring each block
// as it crosses the viewport edge. GPUI still lays out visible + overdraw rows
// only.
const CONVERSATION_LIST_OVERDRAW: f32 = 2048.0;
const INITIAL_HISTORY_RUN_COUNT: usize = 3;
const HISTORY_RUN_PAGE_SIZE: usize = 3;
/// Two lines of prompt text plus the bubble's top padding and border: the user
/// message stays pinned while its response scrolls, so a long prompt must not
/// eat the reading space.
const SOURCE_CONTROL_VIEW_MODE_KEY: &str = "chro.sourceControl.fileViewMode";
/// The docks sit on the shell backdrop with no chrome of their own, so the moat
/// between them and the pane is what the origin's `gap-1.5`/`px-1.5`/`pb-1.5`
/// leaves: invisible beside a dock (backdrop against backdrop) and a thin
/// muted strip under the pane card at the window's bottom edge.
const PANE_GAP: f32 = 6.0;
/// The window title bar. A single pane lifts its tab strip into it.
const TOP_BAR_HEIGHT: f32 = 40.0;
/// A split pane's tab strip, the first row inside its content card.
const TAB_BAR_HEIGHT: f32 = 36.0;
/// Tab pills: fixed height, flexible width between these bounds.
const TAB_HEIGHT: f32 = 28.0;
const TAB_MIN_WIDTH: f32 = 96.0;
const TAB_MAX_WIDTH: f32 = 200.0;
/// A session's header row: its icon button and title with room around them.
const SESSION_HEADER_HEIGHT: f32 = 44.0;
/// Horizontal padding of the session's header row.
const SESSION_HEADER_PADDING_X: f32 = 12.0;
/// Side of the header's square `⋯` button, the row's last item.
const SESSION_HEADER_MENU_BUTTON: f32 = 26.0;

/// Where the `⋯` sits in a session header row laid out at `header`: last
/// in the row, inside its padding, centred vertically.
fn session_header_menu_button(header: Bounds<Pixels>) -> Bounds<Pixels> {
    let side = px(SESSION_HEADER_MENU_BUTTON);
    Bounds::new(
        gpui::point(
            header.right() - px(SESSION_HEADER_PADDING_X) - side,
            header.origin.y + (header.size.height - side) / 2.0,
        ),
        size(side, side),
    )
}
/// Inset of a tab strip's scroll area, so its clip leaves the selected pill's
/// shadow (at most this far out) intact.
const TAB_SHADOW_ROOM: f32 = 4.0;
/// Radius of a pane's content card (`rounded-lg` at the origin).
const PANE_CARD_RADIUS: f32 = 8.0;
const DEEP_LINK_RESOLUTION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockSide {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReviewFileRow {
    path: String,
    status: Option<backend_protocol::FileChangeStatus>,
    staged: bool,
    untracked: bool,
    additions: usize,
    deletions: usize,
}

/// The git change a source-control row stands for, as one decoration letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReviewChangeKind {
    Added,
    Untracked,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
    Unknown,
}

impl ReviewChangeKind {
    /// The glyph inside the framed status badge at the end of a file row.
    fn badge_glyph(self) -> &'static str {
        match self {
            Self::Added | Self::Untracked => "plus",
            Self::Deleted => "minus",
            Self::Renamed | Self::Copied => "arrow-right",
            Self::Modified | Self::TypeChange | Self::Unknown => "circle-filled",
        }
    }

    /// Spoken and tooltip name of the change.
    fn description(self) -> T {
        match self {
            Self::Added => T::ChangeKindAdded,
            Self::Untracked => T::ChangeKindUntracked,
            Self::Modified => T::ChangeKindModified,
            Self::Deleted => T::ChangeKindDeleted,
            Self::Renamed => T::ChangeKindRenamed,
            Self::Copied => T::ChangeKindCopied,
            Self::TypeChange => T::ChangeKindTypeChanged,
            Self::Unknown => T::ChangeKindChanged,
        }
    }
}

impl ReviewFileRow {
    fn file_name(&self) -> &str {
        self.path
            .rsplit('/')
            .find(|segment| !segment.is_empty())
            .unwrap_or("(unknown)")
    }

    /// Repository-relative parent directory, `None` for a root-level file.
    fn directory(&self) -> Option<&str> {
        let trimmed = self.path.trim_end_matches('/');
        trimmed
            .rsplit_once('/')
            .map(|(directory, _)| directory)
            .filter(|directory| !directory.is_empty())
    }

    fn change_kind(&self) -> ReviewChangeKind {
        use backend_protocol::FileChangeStatus as S;
        if self.untracked {
            return ReviewChangeKind::Untracked;
        }
        match self.status {
            Some(S::Added) => ReviewChangeKind::Added,
            Some(S::Modified) => ReviewChangeKind::Modified,
            Some(S::Deleted) => ReviewChangeKind::Deleted,
            Some(S::Renamed) => ReviewChangeKind::Renamed,
            Some(S::Copied) => ReviewChangeKind::Copied,
            Some(S::TypeChange) => ReviewChangeKind::TypeChange,
            None => ReviewChangeKind::Unknown,
        }
    }
}

fn source_control_tree_mode(ui_state: &serde_json::Map<String, serde_json::Value>) -> bool {
    ui_state
        .get(SOURCE_CONTROL_VIEW_MODE_KEY)
        .and_then(serde_json::Value::as_str)
        == Some("tree")
}

struct ReviewActionButtonSpec {
    id: String,
    icon_name: &'static str,
    tooltip: &'static str,
    count: Option<usize>,
    disabled: bool,
    action: Rc<ReviewAction>,
}

fn review_operation_error_fallback(operation: ReviewOperation, locale: Locale) -> &'static str {
    match operation {
        ReviewOperation::Stage => locale.original_text(T::GitStageFailed),
        ReviewOperation::Unstage => locale.original_text(T::GitUnstageFailed),
        ReviewOperation::Commit => locale.original_text(T::GitCommitFailed),
        ReviewOperation::Push => locale.original_text(T::GitPushFailed),
        ReviewOperation::Pull => locale.original_text(T::GitPullFailed),
        ReviewOperation::DiscardAll => locale.original_text(T::GitDiscardFailed),
        ReviewOperation::DiscardFiles => locale.original_text(T::GitDiscardFilesFailed),
        ReviewOperation::Merge => locale.original_text(T::DiffMergeErrorMessage),
        ReviewOperation::Rebase => locale.original_text(T::RebaseErrorMessage),
        ReviewOperation::ChangeTarget => locale.original_text(T::ReviewTargetChangeFailed),
        ReviewOperation::AbortConflicts => "Failed to abort conflicts.",
    }
}

#[derive(Clone)]
enum ResizeDrag {
    Dock {
        side: DockSide,
        start_x: f32,
        start_width: f32,
    },
    Split {
        split_id: SplitId,
        direction: SplitDirection,
        start_coordinate: f32,
        start_sizes: [f32; 2],
        container_extent: f32,
    },
    CbaseColumn {
        resource: FileResourceKey,
        property_id: String,
        start_x: f32,
        start_width: f64,
    },
}

impl ResizeDrag {
    /// The cursor the drag holds for its whole duration.
    fn cursor(&self) -> CursorStyle {
        match self {
            Self::Split {
                direction: SplitDirection::Vertical,
                ..
            } => CursorStyle::ResizeUpDown,
            Self::Dock { .. } | Self::Split { .. } => CursorStyle::ResizeLeftRight,
            Self::CbaseColumn { .. } => CursorStyle::ResizeColumn,
        }
    }
}

#[derive(Clone)]
struct TabDrag {
    tab_id: TabId,
    title: String,
    position: Point<Pixels>,
}

#[derive(Clone)]
struct SessionDrag {
    data_type: &'static str,
    wire_payload: String,
    title: String,
    position: Point<Pixels>,
}

#[derive(Clone)]
struct FileTreeDrag {
    reference_only: bool,
    scope: backend_protocol::WorkspaceScope,
    relative_path: String,
    name: String,
    is_directory: bool,
    entries: Vec<(String, bool)>,
    position: Point<Pixels>,
}

/// The editor of one document: its input view over the document's session,
/// which holds the text and its saving and outlives the editor until saved.
struct FileEditorSession {
    input: Entity<PromptInput>,
    document: crate::services::DocumentSession,
}

impl FileEditorSession {
    /// The document's text and saving state; see [`crate::services::DocumentSession::lock`].
    fn doc(&self) -> std::sync::MutexGuard<'_, crate::services::DocumentState> {
        self.document.lock()
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FileNativeEditorSession {
    view: Entity<editor_view::native::NativeMarkdownEditor>,
    revision: Option<u64>,
    external_revision: Option<String>,
    changes: Option<(Entity<editor_view::native::NativeMarkdownEditor>, String)>,
    _subscription: Subscription,
}

struct FileEditorFindSession {
    open: bool,
    input: Entity<TextInput>,
    model: editor_view::FindModel,
}

struct FileCsvEditorSession {
    horizontal_scroll: ScrollHandle,
    grid: editor_view::CsvGrid,
    active: (usize, usize),
    anchor: (usize, usize),
    cell_input: Entity<TextInput>,
    focus: FocusHandle,
    source_revision: u64,
}

struct FileFrontmatterEditorSession {
    document: editor_view::FrontmatterDocument,
    title_input: Entity<PromptInput>,
    title_error: Option<String>,
    property_inputs: HashMap<String, Entity<TextInput>>,
    body_input: Entity<PromptInput>,
    new_property_input: Entity<TextInput>,
    source_revision: u64,
}

struct CbaseCellEditorSession {
    input: Entity<TextInput>,
    position: knowledge_view::CellPosition,
    file_path: String,
    property_id: String,
    property_type: backend_protocol::CbasePropertyType,
    select_options: Vec<String>,
    select_menu_open: bool,
    date_picker_open: bool,
    date_month: chrono::NaiveDate,
    _focus_out_subscription: Subscription,
}

#[derive(Clone)]
struct CbaseCellEditorSnapshot {
    input: Entity<TextInput>,
    position: knowledge_view::CellPosition,
    property_id: String,
    property_type: backend_protocol::CbasePropertyType,
    select_options: Vec<String>,
    select_menu_open: bool,
    date_picker_open: bool,
    date_month: chrono::NaiveDate,
}

impl CbaseCellEditorSession {
    fn snapshot(&self) -> CbaseCellEditorSnapshot {
        CbaseCellEditorSnapshot {
            input: self.input.clone(),
            position: self.position,
            property_id: self.property_id.clone(),
            property_type: self.property_type,
            select_options: self.select_options.clone(),
            select_menu_open: self.select_menu_open,
            date_picker_open: self.date_picker_open,
            date_month: self.date_month,
        }
    }
}

#[derive(Clone)]
struct CbaseTableRenderContext {
    resource: FileResourceKey,
    columns: Arc<Vec<knowledge_view::CbaseTableColumn>>,
    properties: Arc<indexmap::IndexMap<String, backend_protocol::CbaseProperty>>,
    row_height: f32,
}

struct CbasePaneSession {
    columns_scroll: ScrollHandle,
    horizontal_scroll: ScrollHandle,
    query: knowledge_view::CbaseQueryState,
    source_content: String,
    source_revision: u64,
    focus: FocusHandle,
    focused: Option<knowledge_view::CellPosition>,
    editor: Option<CbaseCellEditorSession>,
    latest_mutations: HashMap<String, Uuid>,
    persist_in_flight: bool,
    persist_queued: bool,
    local_sort: Option<backend_protocol::CbaseSort>,
    local_columns: HashMap<String, Vec<String>>,
    columns_menu_open: bool,
    filter_menu_open: bool,
    filter_value_menu_open: bool,
    sort_menu_open: bool,
    filter_property_menu_open: bool,
    filter_operator_menu_open: bool,
    filter_property_id: Option<String>,
    filter_operator: backend_protocol::FilterOperator,
    filter_value_input: Entity<TextInput>,
}

fn cbase_filter_operator_label(operator: backend_protocol::FilterOperator) -> &'static str {
    use backend_protocol::FilterOperator::*;
    match operator {
        Eq => "is",
        Ne => "is not",
        Lt => "is less than",
        Gt => "is greater than",
        Le => "is at most",
        Ge => "is at least",
        Contains => "contains",
        NotContains => "does not contain",
        StartsWith => "starts with",
        EndsWith => "ends with",
        IsEmpty => "is empty",
        IsNotEmpty => "is not empty",
    }
}

fn cbase_filter_operators(
    property_type: Option<backend_protocol::CbasePropertyType>,
) -> Vec<backend_protocol::FilterOperator> {
    use backend_protocol::FilterOperator::*;
    match property_type {
        Some(
            backend_protocol::CbasePropertyType::Number | backend_protocol::CbasePropertyType::Date,
        ) => vec![Eq, Ne, Lt, Gt, Le, Ge, IsEmpty, IsNotEmpty],
        Some(
            backend_protocol::CbasePropertyType::Checkbox
            | backend_protocol::CbasePropertyType::Select,
        ) => vec![Eq, Ne, IsEmpty, IsNotEmpty],
        _ => vec![
            Eq,
            Ne,
            Contains,
            NotContains,
            StartsWith,
            EndsWith,
            IsEmpty,
            IsNotEmpty,
        ],
    }
}

fn cbase_default_filter_operator(
    property_type: Option<backend_protocol::CbasePropertyType>,
) -> backend_protocol::FilterOperator {
    match property_type {
        Some(
            backend_protocol::CbasePropertyType::Number
            | backend_protocol::CbasePropertyType::Date
            | backend_protocol::CbasePropertyType::Checkbox
            | backend_protocol::CbasePropertyType::Select,
        ) => backend_protocol::FilterOperator::Eq,
        _ => backend_protocol::FilterOperator::Contains,
    }
}

fn cbase_filter_summary(
    filter: &backend_protocol::CbaseFilter,
    properties: &indexmap::IndexMap<String, backend_protocol::CbaseProperty>,
) -> String {
    match filter {
        backend_protocol::CbaseFilter::Condition(condition) => {
            let label = properties.get(&condition.property).map_or_else(
                || condition.property.clone(),
                |property| {
                    property
                        .label
                        .clone()
                        .unwrap_or_else(|| property.key.clone())
                },
            );
            let value = condition
                .value
                .as_ref()
                .filter(|_| {
                    !matches!(
                        condition.op,
                        backend_protocol::FilterOperator::IsEmpty
                            | backend_protocol::FilterOperator::IsNotEmpty
                    )
                })
                .map(knowledge_view::format_property_value)
                .unwrap_or_default();
            format!(
                "{label} {}{}",
                cbase_filter_operator_label(condition.op),
                if value.is_empty() {
                    String::new()
                } else {
                    format!(" {value}")
                }
            )
        }
        backend_protocol::CbaseFilter::And { and } => format!(
            "All of: {}",
            and.iter()
                .map(|entry| cbase_filter_summary(entry, properties))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        backend_protocol::CbaseFilter::Or { or } => format!(
            "Any of: {}",
            or.iter()
                .map(|entry| cbase_filter_summary(entry, properties))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        backend_protocol::CbaseFilter::Not { not } => {
            format!("None of: {}", cbase_filter_summary(not, properties))
        }
    }
}

fn cbase_session_columns(
    session: &CbasePaneSession,
    view: &backend_protocol::CbaseView,
    properties: &indexmap::IndexMap<String, backend_protocol::CbaseProperty>,
) -> Vec<knowledge_view::CbaseTableColumn> {
    if let Some(ids) = session.local_columns.get(&view.id) {
        let mut local_view = view.clone();
        local_view
            .table
            .get_or_insert_with(backend_protocol::CbaseTableView::default)
            .columns = ids.clone();
        knowledge_view::resolve_table_columns(&local_view, properties)
    } else {
        knowledge_view::resolve_table_columns(view, properties)
    }
}

fn cbase_session_rows(session: &CbasePaneSession) -> Vec<backend_protocol::CbaseRow> {
    let mut rows = session.query.active_rows();
    let Some(document) = session.query.document.as_ref() else {
        return rows;
    };
    if let Some(sort) = session.local_sort.as_ref() {
        rows.sort_by(|left, right| {
            let compared = knowledge_view::compare_property_values(
                knowledge_view::resolve_property_value(left, &sort.by, &document.properties)
                    .as_ref(),
                knowledge_view::resolve_property_value(right, &sort.by, &document.properties)
                    .as_ref(),
            );
            if sort.dir == backend_protocol::SortDirection::Asc {
                compared
            } else {
                compared.reverse()
            }
        });
    }
    rows
}

/// A browser tab's web view and address bar. The web view owns the page's
/// history; the address bar shows the address it reports.
struct BrowserPaneSession {
    address_input: Entity<TextInput>,
    native_view: crate::surface_slot::SurfaceSlot,
    /// The address the web view was created with or last told to open, so a
    /// page that moves on by itself keeps its web view.
    surface_url: String,
    /// Why the page failed to load, until the next navigation.
    error: Option<String>,
    /// The page's zoom, 1.0 at the page's own size.
    page_scale: f32,
}

struct FileExcalidrawSession {
    native_view: crate::surface_slot::SurfaceSlot,
    /// The drawing with its images embedded, once they have been read.
    initial_document: Option<String>,
    embedded_at_load: HashSet<String>,
    uploaded_file_refs: HashMap<String, (String, String)>,
}

struct FileCodeMirrorSession {
    ready: bool,
    native_view: crate::surface_slot::SurfaceSlot,
    initial_content: String,
    frontmatter_native_view: crate::surface_slot::SurfaceSlot,
    frontmatter_ready: bool,
    initial_frontmatter_body: String,
    initial_frontmatter_metadata: serde_json::Value,
    source_external_revision: Option<String>,
    /// The base each view holds; `None` until it has been told, which also
    /// covers a page that reloaded.
    sent_change_base: Option<Option<String>>,
    sent_frontmatter_change_base: Option<Option<String>>,
    changes: Option<FileChangesView>,
}

/// The Changes view of one file: a diff against its base, in place of the
/// editor. Its working side edits the same document.
struct FileChangesView {
    native_view: crate::surface_slot::SurfaceSlot,
    ready: bool,
    initial_text: String,
    initial_original: String,
    sent_original: String,
}

struct ExcalidrawAssetUpload {
    resource: FileResourceKey,
    file_id: String,
    relative_path: String,
    mime_type: String,
    bytes: Vec<u8>,
}

#[derive(Clone)]
enum FileImageState {
    Loading {
        source: String,
        signature: u64,
    },
    Ready {
        source: String,
        signature: u64,
        dimensions: (u32, u32),
    },
    Failed {
        source: String,
        signature: u64,
        error: String,
    },
}

impl FileImageState {
    fn matches_source(&self, source: &str, signature: u64) -> bool {
        match self {
            Self::Loading {
                source: candidate,
                signature: candidate_signature,
            }
            | Self::Ready {
                source: candidate,
                signature: candidate_signature,
                ..
            }
            | Self::Failed {
                source: candidate,
                signature: candidate_signature,
                ..
            } => candidate == source && *candidate_signature == signature,
        }
    }
}

#[derive(Clone, Copy)]
enum FileCsvMutation {
    AddRow,
    AddColumn,
    DeleteRow,
    DeleteColumn,
}

#[derive(Clone, Copy)]
enum FileMediaAction {
    ZoomOut,
    ZoomIn,
    Rotate,
    Reset,
}

#[derive(Clone, Copy)]
enum BrowserToolbarAction {
    Back,
    Forward,
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerPopoverView {
    Categories,
    Runtime,
    Model,
    Reasoning,
    Skills,
    Files,
    Sessions,
    Issues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuntimeMenuView {
    Root,
    Model,
    Effort,
    Speed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RuntimeMenuState {
    tab_id: TabId,
    view: RuntimeMenuView,
    active_index: usize,
    /// The model view's rail selection.
    runtime: BaseCodingAgent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExecutionMenuView {
    /// Which project a new session card starts in.
    Project,
    Branch,
    Mode,
    /// Where a new session runs: this computer, Cloud, or a remote host.
    Location,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExecutionMenuState {
    tab_id: TabId,
    view: ExecutionMenuView,
    active_index: usize,
}

#[derive(Clone, Debug)]
struct ExecutionOptionsState {
    project_id: Option<backend_protocol::ProjectId>,
    project_path: Option<String>,
    generation: u64,
    use_worktree: bool,
    is_repository: bool,
    base_branch: Option<String>,
    branches: Vec<BranchInfo>,
    branch_query: String,
    loading: bool,
    error: Option<String>,
}

impl ExecutionOptionsState {
    fn submission_payload(&self) -> (Option<bool>, Option<String>) {
        (Some(self.use_worktree), self.base_branch.clone())
    }
}

#[derive(Clone)]
enum RuntimeMenuItem {
    Axis {
        view: RuntimeMenuView,
        label: &'static str,
        value: String,
    },
    Back(&'static str),
    Heading(String),
    Model(ModelOption),
    Effort(ReasoningEffort),
    Speed(SpeedMode),
}

#[derive(Clone)]
struct ComposerPopoverState {
    kind: ComposerSuggestionKind,
    query: String,
    setting_filter: String,
    trigger_range: Option<Range<usize>>,
    view: ComposerPopoverView,
    active_index: usize,
    generation: u64,
    loading: bool,
    skills: Vec<SkillSummary>,
    files: Vec<ProjectSearchResult>,
    error: Option<String>,
    replace_trigger: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SkillsScopeFilter {
    #[default]
    All,
    Workspace,
    User,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SkillsProviderFilter {
    #[default]
    All,
    Claude,
    Codex,
    Agents,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum PanelLoad<T> {
    #[default]
    NotLoaded,
    Loading,
    Ready(T),
    Failed(String),
}

type SkillsPanelLoadState = PanelLoad<Vec<SkillSummary>>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SkillsPanelState {
    workspace_path: Option<String>,
    generation: u64,
    load: SkillsPanelLoadState,
    scope: SkillsScopeFilter,
    provider: SkillsProviderFilter,
}

impl Default for SkillsPanelState {
    fn default() -> Self {
        Self {
            workspace_path: None,
            generation: 0,
            load: SkillsPanelLoadState::NotLoaded,
            scope: SkillsScopeFilter::All,
            provider: SkillsProviderFilter::All,
        }
    }
}

type McpConfigLoadState = PanelLoad<Box<backend_protocol::McpConfigResponse>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum McpSaveState {
    #[default]
    Idle,
    Saving,
    Saved,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum McpConnectionState {
    #[default]
    NotChecked,
    Loading,
    Ready {
        result: backend_protocol::McpStatusResult,
        checked_at: String,
    },
    Failed {
        error: String,
        checked_at: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct McpPanelState {
    target: BaseCodingAgent,
    target_selected: bool,
    generation: u64,
    load: McpConfigLoadState,
    initial_content: String,
    dirty: bool,
    validation_error: Option<String>,
    parse_warning: Option<String>,
    save: McpSaveState,
    connection: McpConnectionState,
}

impl Default for McpPanelState {
    fn default() -> Self {
        Self {
            target: BaseCodingAgent::ClaudeCode,
            target_selected: false,
            generation: 0,
            load: McpConfigLoadState::NotLoaded,
            initial_content: "{}".into(),
            dirty: false,
            validation_error: None,
            parse_warning: None,
            save: McpSaveState::Idle,
            connection: McpConnectionState::NotChecked,
        }
    }
}

type PiCredentialsLoadState = PanelLoad<Vec<backend_protocol::PiCredentialInfo>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum PiCredentialMutationState {
    #[default]
    Idle,
    Saving(String),
    Deleting(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PiCredentialsPanelState {
    generation: u64,
    load: PiCredentialsLoadState,
    selected_provider: String,
    custom_provider: String,
    provider_menu_open: bool,
    mutation: PiCredentialMutationState,
}

impl Default for PiCredentialsPanelState {
    fn default() -> Self {
        Self {
            generation: 0,
            load: PiCredentialsLoadState::NotLoaded,
            selected_provider: String::new(),
            custom_provider: String::new(),
            provider_menu_open: false,
            mutation: PiCredentialMutationState::Idle,
        }
    }
}

const PI_CREDENTIAL_PROVIDERS: &[(&str, &str)] = &[
    ("openai", "OpenAI"),
    ("google", "Google Gemini"),
    ("openrouter", "OpenRouter"),
    ("anthropic", "Anthropic"),
    ("xai", "xAI (Grok)"),
    ("deepseek", "DeepSeek"),
    ("groq", "Groq"),
    ("cerebras", "Cerebras"),
    ("mistral", "Mistral"),
    ("together", "Together AI"),
    ("fireworks", "Fireworks"),
    ("moonshotai", "Moonshot (Kimi)"),
    ("minimax", "MiniMax"),
    ("huggingface", "Hugging Face"),
    ("nvidia", "NVIDIA NIM"),
    ("amazon-bedrock", "Amazon Bedrock"),
];

fn pi_provider_label(provider: &str) -> &str {
    PI_CREDENTIAL_PROVIDERS
        .iter()
        .find_map(|(id, label)| (*id == provider).then_some(*label))
        .unwrap_or(provider)
}

fn format_byte_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
fn resolved_feature_flag(
    disabled_beta_features: &std::collections::BTreeSet<String>,
    key: &str,
    server_enabled: bool,
) -> bool {
    server_enabled && !disabled_beta_features.contains(key)
}

const DEFAULT_MERGE_COMMIT_TEMPLATE: &str =
    Locale::En.original_text(T::MergeCommitTemplatePlaceholder);
const WORKSPACE_LEADER_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GlobalWorkspaceShortcut {
    Palette,
    Issues,
    FileSearch,
    NewChat,
    CloseTab,
}

/// The surface that owns the keyboard for a given workspace state.
///
/// macOS answers a key that no responder handles with the system alert sound,
/// and a window whose focused element left the element tree dispatches nothing
/// at all. Resolving every "give the keyboard back" path through one decision
/// keeps both states unreachable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyboardOwner {
    Settings,
    CommandPalette,
    Composer(TabId),
    Terminal(Uuid),
    /// The workspace itself: menus and popovers read arrows and Enter through
    /// the workspace key handler, and surfaces without a text field have
    /// nowhere else to put focus.
    Workspace,
}

fn keyboard_owner(
    settings_modal_open: bool,
    command_palette_open: bool,
    active_tab: Option<(TabId, &TabKind)>,
) -> KeyboardOwner {
    if settings_modal_open {
        return KeyboardOwner::Settings;
    }
    if command_palette_open {
        return KeyboardOwner::CommandPalette;
    }
    match active_tab {
        Some((tab_id, TabKind::Overview | TabKind::Session { .. })) => {
            KeyboardOwner::Composer(tab_id)
        }
        Some((_, TabKind::Terminal { terminal_id, .. })) => KeyboardOwner::Terminal(*terminal_id),
        _ => KeyboardOwner::Workspace,
    }
}

/// Whether a keystroke that reached the workspace unhandled would fall through
/// to AppKit, which ends the responder chain with the system alert sound.
/// Keystrokes carrying a character are still needed by the input context, and
/// modified keystrokes may belong to a menu equivalent or to the window server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTraversal {
    Next,
    Previous,
}

/// Tab and Shift+Tab move keyboard focus through the controls, as they do in
/// a browser. Any other modifier leaves the key to shortcuts.
fn focus_traversal(keystroke: &Keystroke) -> Option<FocusTraversal> {
    let modifiers = keystroke.modifiers;
    if keystroke.key != "tab" || modifiers.platform || modifiers.control || modifiers.alt {
        return None;
    }
    Some(if modifiers.shift {
        FocusTraversal::Previous
    } else {
        FocusTraversal::Next
    })
}

fn unhandled_keystroke_is_dead_end(keystroke: &Keystroke) -> bool {
    keystroke.key_char.is_none()
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.function
}

fn secondary_shortcut(key: &str) -> String {
    secondary_shortcut_on(crate::shell::host::platform(), key)
}

fn secondary_shortcut_on(platform: ui_core::host::Platform, key: &str) -> String {
    if platform == ui_core::host::Platform::Mac {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

fn match_global_workspace_shortcut(
    key: &str,
    secondary: bool,
    shift: bool,
    alt: bool,
) -> Option<GlobalWorkspaceShortcut> {
    if !secondary || alt {
        return None;
    }
    if shift {
        return key
            .eq_ignore_ascii_case("f")
            .then_some(GlobalWorkspaceShortcut::FileSearch);
    }
    match key.to_ascii_lowercase().as_str() {
        "k" | "p" => Some(GlobalWorkspaceShortcut::Palette),
        "i" => Some(GlobalWorkspaceShortcut::Issues),
        "n" => Some(GlobalWorkspaceShortcut::NewChat),
        "w" => Some(GlobalWorkspaceShortcut::CloseTab),
        _ => None,
    }
}

fn match_workspace_leader(
    deadline: &mut Option<Tick>,
    key: &str,
    has_modifiers: bool,
    editable_or_native_surface: bool,
    now: Tick,
) -> bool {
    if has_modifiers || editable_or_native_surface {
        *deadline = None;
        return false;
    }
    if let Some(expires_at) = deadline.take() {
        if now <= expires_at {
            return key == "s";
        }
    }
    if key == "g" {
        *deadline = Some(now.saturating_add(WORKSPACE_LEADER_TIMEOUT));
    }
    false
}

type MergeSettingsLoadState = PanelLoad<()>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum MergeSettingsSaveState {
    #[default]
    Idle,
    Saving,
    Saved,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MergeSettingsPanelState {
    generation: u64,
    load: MergeSettingsLoadState,
    initial_template: String,
    dirty: bool,
    save: MergeSettingsSaveState,
}

impl Default for MergeSettingsPanelState {
    fn default() -> Self {
        Self {
            generation: 0,
            load: MergeSettingsLoadState::NotLoaded,
            initial_template: DEFAULT_MERGE_COMMIT_TEMPLATE.into(),
            dirty: false,
            save: MergeSettingsSaveState::Idle,
        }
    }
}

type WorktreeDiagnosticsLoadState = PanelLoad<WorktreeDiagnosticsPayload>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum WorktreeCleanupState {
    #[default]
    Idle,
    Cleaning,
    Succeeded(backend_protocol::CleanupWorktreesResponse),
    Failed(String),
}

/// Human label for the task state behind a worktree directory. Shared by the
/// settings list and the accessibility tree so both read the same word.
fn worktree_activity_label(
    activity: backend_protocol::WorktreeActivity,
    locale: Locale,
) -> &'static str {
    match activity {
        backend_protocol::WorktreeActivity::Finished => locale.text(M::WorktreeActivityFinished),
        backend_protocol::WorktreeActivity::Active => locale.text(M::WorktreeActivityActive),
        backend_protocol::WorktreeActivity::Unknown => locale.text(M::WorktreeActivityUnknown),
    }
}

/// One-line description of a worktree row for screen readers.
fn worktree_entry_label(entry: &backend_protocol::WorktreeEntryInfo, locale: Locale) -> String {
    let activity = worktree_activity_label(entry.activity, locale);
    match &entry.project {
        Some(project) => format!("{}, {project}, {activity}", entry.name),
        None => format!("{}, {activity}", entry.name),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WorktreeDiagnosticsPanelState {
    generation: u64,
    cleanup_generation: u64,
    load: WorktreeDiagnosticsLoadState,
    selected_paths: HashSet<String>,
    cleanup: WorktreeCleanupState,
    /// Show only the directories owned by this project. `None` shows every one.
    project_filter: Option<String>,
    /// Hide directories whose task still has work open.
    finished_only: bool,
}

impl WorktreeDiagnosticsPanelState {
    fn entries(&self) -> &[backend_protocol::WorktreeEntryInfo] {
        match &self.load {
            WorktreeDiagnosticsLoadState::Ready(payload) => &payload.info.entries,
            _ => &[],
        }
    }

    fn shows(&self, entry: &backend_protocol::WorktreeEntryInfo) -> bool {
        if self.finished_only && entry.activity != backend_protocol::WorktreeActivity::Finished {
            return false;
        }
        match &self.project_filter {
            Some(project) => entry.project.as_deref() == Some(project.as_str()),
            None => true,
        }
    }

    fn visible_entries(&self) -> Vec<&backend_protocol::WorktreeEntryInfo> {
        self.entries()
            .iter()
            .filter(|entry| self.shows(entry))
            .collect()
    }

    fn visible_paths(&self) -> Vec<String> {
        self.visible_entries()
            .into_iter()
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// Selected paths in listing order, so the confirmation dialog and the
    /// delete request agree on what is about to go.
    fn selected_visible_paths(&self) -> Vec<String> {
        self.visible_entries()
            .into_iter()
            .filter(|entry| self.selected_paths.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// Project names present in the listing, for the filter row.
    fn projects(&self) -> Vec<String> {
        let mut projects: Vec<String> = self
            .entries()
            .iter()
            .filter_map(|entry| entry.project.clone())
            .collect();
        projects.sort();
        projects.dedup();
        projects
    }

    fn project_entry_count(&self, project: &str) -> usize {
        self.entries()
            .iter()
            .filter(|entry| entry.project.as_deref() == Some(project))
            .count()
    }

    /// Drop selections the filters just hid, so a narrowed list can never
    /// delete a directory the user can no longer see.
    fn drop_hidden_selections(&mut self) {
        let visible: HashSet<String> = self.visible_paths().into_iter().collect();
        self.selected_paths.retain(|path| visible.contains(path));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum FeatureFlagsLoadState {
    #[default]
    NotLoaded,
    Loading(Vec<backend_protocol::FlagView>),
    Ready(Vec<backend_protocol::FlagView>),
    Failed {
        last_good: Vec<backend_protocol::FlagView>,
        error: String,
    },
}

impl FeatureFlagsLoadState {
    fn registry(&self) -> &[backend_protocol::FlagView] {
        match self {
            Self::NotLoaded => &[],
            Self::Loading(registry) | Self::Ready(registry) => registry,
            Self::Failed { last_good, .. } => last_good,
        }
    }

    fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FeatureFlagsPanelState {
    generation: u64,
    load: FeatureFlagsLoadState,
    open_override_menu: Option<String>,
    dev_overrides: std::collections::BTreeMap<String, bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GalleryLoadState {
    Loading,
    Ready(backend_protocol::MediaEnvelope),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GalleryPaneState {
    generation: u64,
    load: GalleryLoadState,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GalleryGridLayout {
    columns: usize,
    tile_size: f32,
    row_height: f32,
}

#[derive(Clone)]
enum GalleryVideoThumbnailState {
    Loading,
    Ready(Arc<GpuiImage>),
    Failed,
}

/// The icon buttons on an archived-session row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArchiveRowAction {
    Restore,
    Delete,
}

/// One icon button in the archive popover: which row, which action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ArchiveRowButton {
    index: usize,
    action: ArchiveRowAction,
}

/// The press-scale animation of an archive row button.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ArchivePressTransition {
    button: ArchiveRowButton,
    from_scale: f32,
    to_scale: f32,
    generation: u64,
    started_at: Tick,
}

#[derive(Clone)]
enum ComposerPopoverItem {
    Category(ComposerPopoverView),
    SettingCategory {
        view: ComposerPopoverView,
        label: &'static str,
        value: String,
        icon: &'static str,
    },
    RuntimeOption(BaseCodingAgent),
    ModelOption(ModelOption),
    ReasoningOption(ReasoningEffort),
    Skill(SkillSummary),
    Session(composer::PopoverSession),
    File(ProjectSearchResult),
    Issue(Box<crate::issues::ProjectIssue>),
}

#[derive(Clone)]
struct ImageUploadPreview(Arc<GpuiImage>);

#[derive(Clone)]
enum ImageUploadStatus {
    WaitingForRuns,
    Uploading,
    Error(String),
    Uploaded(ImageResponse),
}

#[derive(Clone)]
struct ImageUploadItem {
    client_id: uuid::Uuid,
    name: String,
    preview: ImageUploadPreview,
    upload: ImageUploadMultipart,
    status: ImageUploadStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingPromptPhase {
    Creating,
    CancellingCreate,
    Running {
        run_id: backend_protocol::RunId,
    },
    Stopping {
        run_id: Option<backend_protocol::RunId>,
    },
}

impl PendingPromptPhase {
    fn is_stopping(&self) -> bool {
        matches!(self, Self::CancellingCreate | Self::Stopping { .. })
    }

    /// The run the backend accepted for the send, once it has.
    fn run_id(&self) -> Option<backend_protocol::RunId> {
        match self {
            Self::Running { run_id }
            | Self::Stopping {
                run_id: Some(run_id),
            } => Some(*run_id),
            Self::Creating | Self::CancellingCreate | Self::Stopping { run_id: None } => None,
        }
    }
}

#[derive(Clone)]
struct PromptRestoration {
    draft: StoredPromptDraft,
    /// The prompt exactly as the conversation should show it while it is in
    /// flight, including any attached-image markdown.
    optimistic: String,
}

#[derive(Clone)]
struct PendingPromptState {
    task_id: Option<TaskId>,
    phase: PendingPromptPhase,
    restoration: Option<PromptRestoration>,
    retry_queue_item: Option<PromptQueueItem>,
}

/// Everything sidebar membership depends on besides the displayed list.
#[derive(PartialEq)]
struct SidebarVisibleInputs {
    display: u64,
    deleting: HashSet<TaskId>,
    open_ids: HashSet<backend_protocol::ProjectId>,
    scratch_ids: HashSet<backend_protocol::ProjectId>,
}

/// A sent prompt's effect on the session list until the backend's own rows
/// reflect it.
#[derive(Clone, PartialEq)]
struct PendingTaskOverlay {
    /// The row the submission shows: a provisional row for a new session, a
    /// copy of the task's row for a follow-up.
    task: backend_protocol::Task,
    /// The backend task the submission belongs to. A follow-up names it from
    /// the start; a new session learns it only from its own create result,
    /// and shows as its provisional row until then.
    target: Option<TaskId>,
    /// When the prompt was sent; a task row updated after it with no run
    /// active has settled the send.
    submitted_at: chrono::DateTime<chrono::Utc>,
}

impl PendingTaskOverlay {
    /// The row the overlay applies to: its backend task once known,
    /// otherwise its own provisional row.
    fn row_id(&self) -> TaskId {
        self.target.unwrap_or(self.task.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PromptQueueKey {
    Pending(TabId),
    Task(TaskId),
}

#[derive(Clone)]
struct PromptQueueItem {
    id: Uuid,
    created_at: u64,
    label: String,
    request: QueuedPrompt,
    restoration: PromptRestoration,
}

#[derive(Clone)]
struct SendNowPromptItem {
    queue_key: PromptQueueKey,
    item: PromptQueueItem,
    deadline: Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendNowStart {
    DispatchImmediately,
    CancelAndPoll,
}

fn send_now_start(is_sending: bool) -> SendNowStart {
    if is_sending {
        SendNowStart::CancelAndPoll
    } else {
        SendNowStart::DispatchImmediately
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendNowPoll {
    Wait,
    Dispatch,
    RestoreBlocked,
}

fn send_now_poll(tab_available: bool, is_sending: bool, deadline_elapsed: bool) -> SendNowPoll {
    if !tab_available {
        SendNowPoll::RestoreBlocked
    } else if !is_sending {
        SendNowPoll::Dispatch
    } else if deadline_elapsed {
        SendNowPoll::RestoreBlocked
    } else {
        SendNowPoll::Wait
    }
}

fn prompt_queue_may_auto_dispatch(
    blocked: bool,
    send_now_in_flight: bool,
    is_sending: bool,
    has_task: bool,
) -> bool {
    // A known task hands the held message to the server queue immediately.
    !blocked && !send_now_in_flight && (has_task || !is_sending)
}

#[derive(Clone, Debug)]
struct SidebarProjectGroup {
    id: backend_protocol::ProjectId,
    name: String,
    badge_color: Option<String>,
    tasks: Vec<backend_protocol::Task>,
}

#[derive(Clone, Debug)]
struct SidebarSessionGroup {
    key: String,
    name: String,
    tasks: Vec<backend_protocol::Task>,
}

#[derive(Clone, Copy)]
struct SidebarProjectMenu {
    project_id: backend_protocol::ProjectId,
    position: Point<Pixels>,
    active_index: usize,
}

#[derive(Clone, Copy)]
enum SidebarProjectMenuAction {
    Reveal,
    Remove,
}

impl SidebarProjectMenuAction {
    const ALL: [Self; 2] = [Self::Reveal, Self::Remove];
}

#[derive(Clone, Copy)]
struct TabContextMenu {
    tab_id: TabId,
    owner_pane_id: PaneId,
    position: Point<Pixels>,
    pinned: bool,
    /// The session the tab shows, whose title the menu can rename.
    session: Option<TaskId>,
    active_index: usize,
}

impl TabContextMenu {
    /// The menu's items in order; keyboard navigation counts in this list.
    fn actions(&self) -> Vec<TabMenuAction> {
        TabMenuAction::ALL
            .into_iter()
            .filter(|action| *action != TabMenuAction::Rename || self.session.is_some())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabMenuAction {
    Close,
    CloseOthers,
    CloseToRight,
    Rename,
    TogglePin,
    SplitRight,
    SplitDown,
}

impl TabMenuAction {
    const ALL: [Self; 7] = [
        Self::Close,
        Self::CloseOthers,
        Self::CloseToRight,
        Self::Rename,
        Self::TogglePin,
        Self::SplitRight,
        Self::SplitDown,
    ];

    /// Items after which the menu draws a separator.
    fn ends_group(self) -> bool {
        matches!(self, Self::CloseToRight | Self::TogglePin)
    }
}

impl Render for TabDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(90.0))
            .pt(self.position.y - px(18.0))
            .child(
                div()
                    .w(px(180.0))
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .text_size(px(12.0))
                    .child(div().truncate().child(self.title.clone())),
            )
    }
}

impl Render for SessionDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(88.0))
            .pt(self.position.y - px(17.0))
            .child(
                div()
                    .max_w(px(220.0))
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(p::primary_alpha(0.3))
                    .bg(p::card_bg())
                    .text_size(px(12.0))
                    .text_color(p::blue())
                    .child(icon("messages-square", 14.0, p::blue()))
                    .child(div().min_w_0().truncate().child(self.title.clone())),
            )
    }
}

impl Render for FileTreeDrag {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let copying = window.modifiers().alt && !self.reference_only;
        div()
            .pl(self.position.x + px(12.0))
            .pt(self.position.y - px(8.0))
            .child(
                div()
                    .max_w(px(240.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(9.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(p::primary_alpha(0.45))
                    .bg(p::card_bg())
                    .shadow_md()
                    .text_size(px(11.5))
                    .child(icon(
                        if self.is_directory {
                            "folder"
                        } else {
                            "file-text"
                        },
                        13.0,
                        p::blue(),
                    ))
                    .when(copying, |preview| {
                        preview.child(icon("plus", 11.0, p::added()))
                    })
                    .child(div().min_w_0().truncate().child(self.name.clone())),
            )
    }
}

#[derive(Clone)]
struct ShellToast {
    generation: u64,
    title: String,
    warning: bool,
    description: Option<String>,
    action: Option<polish::ToastAction>,
}

#[derive(Clone)]
struct RenderFailure {
    details: String,
}

struct RecoveryAccessibilityContent<'a> {
    title: &'a str,
    description: &'a str,
    details: &'a str,
    retry: bool,
}

#[derive(Clone)]
struct PendingDeepLink {
    target: DeepLinkTarget,
    received_at: Tick,
    /// Set when `chro desktop open` asked for it: the ticket its outcome is
    /// reported under and the right-dock panel to show once it opened.
    command: Option<(u64, Option<::workspace::RightDockPanel>)>,
}

#[derive(Clone)]
enum PendingDestructiveAction {
    DiscardChanges {
        scope: backend_protocol::GitScope,
        action: ReviewAction,
        targets: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ConfirmationButton {
    #[default]
    Cancel,
    Confirm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfirmationKeyAction {
    Dismiss,
    Focus(ConfirmationButton),
    ToggleFocus,
    Activate,
    Consume,
}

fn confirmation_key_action(key: &str) -> ConfirmationKeyAction {
    match key {
        "escape" => ConfirmationKeyAction::Dismiss,
        "tab" => ConfirmationKeyAction::ToggleFocus,
        "left" | "arrowleft" => ConfirmationKeyAction::Focus(ConfirmationButton::Cancel),
        "right" | "arrowright" => ConfirmationKeyAction::Focus(ConfirmationButton::Confirm),
        "enter" | "return" | "space" | " " => ConfirmationKeyAction::Activate,
        _ => ConfirmationKeyAction::Consume,
    }
}

impl PendingDestructiveAction {
    fn title(&self) -> &'static str {
        match self {
            Self::DiscardChanges { .. } => "Discard changes?",
        }
    }

    fn explanation(&self) -> &'static str {
        match self {
            Self::DiscardChanges { .. } => {
                "Uncommitted file contents will be permanently discarded and cannot be recovered by Chro."
            }
        }
    }

    fn confirm_label(&self, _locale: Locale) -> &'static str {
        match self {
            Self::DiscardChanges { .. } => "Discard changes",
        }
    }

    fn targets(&self) -> Vec<String> {
        match self {
            Self::DiscardChanges { targets, .. } => targets.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileTreeMenuMode {
    Entries,
    NewFile,
}

#[derive(Clone)]
struct FileTreeContextMenu {
    mode: FileTreeMenuMode,
    scope: backend_protocol::WorkspaceScope,
    relative_path: String,
    is_directory: bool,
    operation_paths: Vec<String>,
    position: Point<Pixels>,
}

#[derive(Clone)]
struct PendingFileDelete {
    project_id: backend_protocol::ProjectId,
    relative_paths: Vec<String>,
}

#[derive(Clone)]
struct PendingFileMove {
    project_id: backend_protocol::ProjectId,
    relative_paths: Vec<String>,
    search_input: Entity<TextInput>,
    target_parent: String,
    error: Option<String>,
}

#[derive(Clone)]
struct PendingFileRename {
    project_id: backend_protocol::ProjectId,
    old_relative_path: String,
    input: Entity<PromptInput>,
    started_at: Tick,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileTreeMenuAction {
    NewFile(NewFileKind),
    NewFolder,
    AddFolder,
    RemoveRoot,
    Rename,
    Duplicate,
    Move,
    CopyFullPath,
    CopyRelativePath,
    Reveal,
    Delete,
}

#[derive(Clone)]
struct DiffRevealRequest {
    scope: backend_protocol::GitScope,
    path: String,
    token: u64,
}

enum DiffRevealStep {
    Cancelled,
    Waiting,
    Measured { aligned: bool, content_height: f32 },
}

#[derive(Default)]
struct DiffRevealSettler {
    aligned_frames: usize,
    last_content_height: Option<f32>,
}

impl DiffRevealSettler {
    fn observe(&mut self, aligned: bool, content_height: f32) -> bool {
        if self
            .last_content_height
            .is_none_or(|previous| previous != content_height)
        {
            self.last_content_height = Some(content_height);
            self.aligned_frames = 0;
        }
        if aligned {
            self.aligned_frames += 1;
        } else {
            self.aligned_frames = 0;
        }
        self.aligned_frames >= 3
    }
}

fn resolve_diff_reveal_path(
    request: Option<&DiffRevealRequest>,
    scope: backend_protocol::GitScope,
    paths: &[String],
    handled_token: u64,
) -> Option<(usize, String, u64)> {
    let request = request?;
    if request.scope != scope || request.token == handled_token {
        return None;
    }
    let wanted = request.path.trim_start_matches('/');
    if wanted.is_empty() {
        return None;
    }
    paths
        .iter()
        .position(|path| path.trim_start_matches('/') == wanted)
        .map(|index| (index, paths[index].clone(), request.token))
}

fn place_pointer_overlay(
    viewport_width: f32,
    viewport_height: f32,
    pointer_x: f32,
    pointer_y: f32,
    overlay_width: f32,
    overlay_height: f32,
) -> ui_core::OverlayPlacement {
    ui_core::place_overlay(ui_core::OverlayPlacementRequest {
        viewport: ui_core::OverlayRect {
            x: 0.0,
            y: 0.0,
            width: viewport_width,
            height: viewport_height,
        },
        anchor: ui_core::OverlayRect {
            x: pointer_x,
            y: pointer_y,
            width: 0.0,
            height: 0.0,
        },
        overlay_width,
        overlay_height,
        preferred_side: ui_core::OverlaySide::Bottom,
        align: ui_core::OverlayAlign::Start,
        side_offset: 0.0,
        collision_padding: 8.0,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RightPanelSegmentKeyAction {
    Move(ui_core::SegmentedFocusCommand),
    Activate,
    Ignore,
}

fn right_panel_segment_key_action(key: &str) -> RightPanelSegmentKeyAction {
    match key {
        "left" | "arrowleft" | "up" | "arrowup" => {
            RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::Previous)
        }
        "right" | "arrowright" | "down" | "arrowdown" => {
            RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::Next)
        }
        "home" => RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::First),
        "end" => RightPanelSegmentKeyAction::Move(ui_core::SegmentedFocusCommand::Last),
        "enter" | "return" | "space" | " " => RightPanelSegmentKeyAction::Activate,
        _ => RightPanelSegmentKeyAction::Ignore,
    }
}

/// Installs, once per app and before any window opens, what every window of
/// the shared UI needs: the host clock, the theme for `theme` (a system
/// theme follows the window appearance), the collation locale, the motion
/// and text-input actions and the UI font. Fonts are the host's to add.
pub fn init(clock: Rc<dyn ui_core::host::Clock>, theme: ui_core::ThemeMode, cx: &mut App) {
    let dark = match theme {
        ui_core::ThemeMode::Light => false,
        ui_core::ThemeMode::Dark => true,
        ui_core::ThemeMode::System => matches!(
            cx.window_appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ),
    };
    p::set_dark(dark);
    // Grayscale text on every platform, so the desktop (macOS, Linux, whose
    // default is subpixel) and the web draw the same glyphs.
    cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
    fluid_ui::init(
        if dark {
            fluid_ui::Appearance::Dark
        } else {
            fluid_ui::Appearance::Light
        },
        false,
        cx,
    );
    crate::session_grouping::set_collation_locale(&clock.environment().locale);
    ShellHost::install(cx, clock);
    backend_lifecycle::intercept_quit_keys(cx);
    crate::motion::init(cx);
    crate::prompt_input::init(cx);
    p::install_fluid_font(cx);
}

/// The workspace shell of a window, over the window's host view and the
/// mount for its child surfaces. Hydration and services start once the host
/// asks for them; nothing here starts a server.
pub fn open(
    host: Rc<dyn ui_core::host::Host>,
    surfaces: Rc<dyn browser_view::SurfaceMount>,
    options: ShellOptions,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ChroShell> {
    // The edge's text field searches sessions; every other window's opens
    // the command palette.
    let placeholder = if options.window_id == crate::edge::WINDOW_ID {
        "Search sessions"
    } else {
        Locale::En.original_text(T::CommandPalettePlaceholder)
    };
    let palette_input = crate::input_chrome::build_text_input(cx, placeholder);
    cx.new(|cx| ChroShell::new(cx, window, palette_input, host, surfaces, options))
}

/// A window's starting state, beside the host view and surface mount
/// [`open`] takes.
#[derive(Clone)]
pub struct ShellOptions {
    /// The stored workspace UI document, which the host loads before it
    /// opens the window so the first frame shows the restored layout.
    pub stored_workspace_ui: Option<ui_core::host::StoredValue>,
    /// The stored beta switches, loaded the same way.
    pub stored_beta_features: Option<ui_core::host::StoredValue>,
    /// The stored edge toolbar preferences, loaded the same way.
    pub stored_edge_preferences: Option<ui_core::host::StoredValue>,
    /// Where the host keeps the report of a crash, for the recovery view to
    /// name; `None` where the host keeps none.
    pub crash_report_location: Option<String>,
    /// Where terminal screens are kept between launches; `None` where the
    /// host keeps none.
    pub terminal_snapshot_directory: Option<PathBuf>,
    /// The performance harness's host, for a run that asks for a report.
    pub performance: Option<Rc<dyn crate::performance_host::PerformanceHost>>,
    /// The host's canonical spelling of local paths; `None` keeps them as
    /// given.
    pub canonical_path: Option<fn(&Path) -> PathBuf>,
    /// Behaviors end-to-end runs switch on.
    pub e2e: E2eHooks,
    /// The host's edge platform; `None` where the host opens no edge
    /// window.
    pub edge_platform: Option<Rc<dyn EdgePlatform>>,
    pub app_settings: ::settings::AppSettings,
    pub metrics: LaunchMetrics,
    pub previous_panic_report: Option<String>,
    pub window_id: String,
    pub initial_workspace_path: Option<String>,
    pub initial_route_path: Option<String>,
}

/// Behaviors an end-to-end run switches on.
#[derive(Clone, Copy, Debug, Default)]
pub struct E2eHooks {
    /// Panic in the next render, to exercise the render boundary.
    pub render_panic: bool,
    /// Show file views without the native editor.
    pub native_editor_fallback: bool,
}

/// How long a dock takes to open or close. The reference mounts docks
/// instantly; the port keeps a short slide because a dock that pops in and
/// out of the layout reads as a jump.
const DOCK_VISIBILITY_MS: u64 = 180;

/// A dock opening or closing: its width and opacity ease between zero and the
/// dock's width while this is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DockVisibilityTransition {
    collapsed: bool,
    generation: u64,
}

pub struct ChroShell {
    /// The shell's clock, for timestamps taken where no app context is at
    /// hand.
    clock: Rc<dyn ui_core::host::Clock>,
    region_views: RefCell<HashMap<regions::Region, Entity<regions::RegionView<ChroShell>>>>,
    root_work: regions::RootWork,
    pub(crate) edge: crate::edge::State,
    /// The edge window's event sources, once [`ChroShell::start_edge`] ran.
    edge_driver: Option<edge::EdgeDriver>,
    /// This shell, held weakly, for callbacks its own children keep.
    this: gpui::WeakEntity<ChroShell>,
    surfaces: SurfaceStore,
    pub workspace: WorkspaceState,
    pub hydration: HydrationState,
    pub api: SharedApiState,
    /// This window's host view.
    host: Rc<dyn ui_core::host::Host>,
    /// Puts the host's child surfaces into this window's element tree.
    surface_mount: Rc<dyn browser_view::SurfaceMount>,
    edge_platform: Option<Rc<dyn EdgePlatform>>,
    /// The window's host event subscription.
    _host_events: Task<()>,
    /// The housekeeping and feed loops run (see `start_services`).
    services_started: bool,
    /// The native window is gone; loops that outlive it stop.
    window_closed: bool,
    /// Whether the backend is ready to serve requests and resources.
    backend_ready: bool,
    /// The window's backend drivers, while the backend is ready.
    backend_drivers: Option<crate::services::rt::JoinHandle<()>>,
    pending_deep_links: VecDeque<PendingDeepLink>,
    updater: crate::updater::UpdaterState,
    settings_state: settings::SettingsState,
    task_notification_tracker: TaskNotificationTracker,
    task_notification_epoch: u64,
    attention: ui_core::host::AttentionStatus,
    window_active: bool,
    last_recorded_route: Option<&'static str>,
    window_id: String,
    window_handle: AnyWindowHandle,
    initial_workspace_path: Option<String>,
    initial_route_path: Option<String>,
    initial_route_project_applied: bool,
    /// The window opened at a route and has not had input since: whatever
    /// that route opens (a session, then the file it reveals) is where the
    /// history starts, not steps of it. Opening at a route is not navigation.
    navigation_landing: bool,
    /// The tree last published to the host, which maps assistive
    /// technology requests back to controls.
    /// Shared with the local API, which serves it to `chro desktop tree`.
    accessibility: std::sync::Arc<crate::accessibility::AccessibilitySnapshot>,
    accessibility_focus_control: Option<String>,
    /// Accessibility nodes declared where their controls render.
    painted_accessibility: accessibility::painted::PaintedNodes,
    composers: HashMap<TabId, Entity<PromptInput>>,
    dictation: crate::dictation_flow::State,
    composer_drafts: HashMap<TabId, StoredPromptDraft>,
    focus_bar: Option<focus_bar::Bar>,
    composer_popovers: HashMap<TabId, ComposerPopoverState>,
    skills_panel: SkillsPanelState,
    skills_search_input: Entity<TextInput>,
    galleries: HashMap<backend_protocol::WorkspaceScope, GalleryPaneState>,
    gallery_grid_layouts: HashMap<backend_protocol::WorkspaceScope, GalleryGridLayout>,
    gallery_video_thumbnails:
        HashMap<(backend_protocol::WorkspaceScope, String), GalleryVideoThumbnailState>,
    gallery_list_states: RefCell<HashMap<backend_protocol::WorkspaceScope, ListState>>,
    gallery_tile_focus_handles:
        RefCell<HashMap<(backend_protocol::WorkspaceScope, String), FocusHandle>>,
    image_uploads: HashMap<TabId, Vec<ImageUploadItem>>,
    /// The window's workspace data, which the workspace views subscribe to.
    workspace_store: Entity<WorkspaceStore>,
    review_commit_inputs: HashMap<backend_protocol::GitScope, Entity<PromptInput>>,
    /// The AI commit message request in flight for each repository; dropping
    /// the task cancels it.
    commit_message_generations: HashMap<backend_protocol::GitScope, Task<()>>,
    source_control_all_scopes: HashMap<backend_protocol::GitScope, bool>,
    source_control_tree_mode: bool,
    /// Each repository's change list: what is folded, where it is scrolled
    /// and the rows derived for its current state. Rendering derives rows
    /// on a miss, hence the cell.
    source_control_lists: RefCell<HashMap<backend_protocol::GitScope, right_dock::ChangeListState>>,
    changed_file_trees: file::ChangedFileTrees,
    file_tree_rows_cache: file::FileTreeRows,
    /// The files the window has open as the disk holds them, which the file
    /// views subscribe to.
    documents: Entity<DocumentStore>,
    file_editor_sessions: HashMap<FileResourceKey, FileEditorSession>,
    file_editor_preview: HashSet<FileResourceKey>,
    file_html_initialized: HashSet<FileResourceKey>,
    pane_maximized: bool,
    polish_state: polish::PolishState,
    file_editor_finds: HashMap<FileResourceKey, FileEditorFindSession>,
    file_views: file::FileViewState,
    knowledge_views: file::KnowledgeViewState,
    pending_cbase_new_notes: HashMap<Uuid, FileResourceKey>,
    file_title_focus_out_subscriptions: HashMap<FileResourceKey, Vec<Subscription>>,
    file_media_viewers: HashMap<FileResourceKey, editor_view::MediaViewerTransform>,
    last_active_file_resource: Option<FileResourceKey>,
    pending_file_changes: HashSet<FileResourceKey>,
    /// The page whose edit is being applied; it is not sent its own text back.
    codemirror_edit_origin: Option<CodeMirrorSurface>,
    last_used_composer_tab: Option<TabId>,
    file_image_states: HashMap<FileResourceKey, FileImageState>,
    file_native_views: RefCell<HashMap<FileResourceKey, crate::surface_slot::SurfaceSlot>>,
    file_codemirror_sessions: HashMap<FileResourceKey, FileCodeMirrorSession>,
    #[cfg(not(target_arch = "wasm32"))]
    file_native_editors: HashMap<FileResourceKey, FileNativeEditorSession>,
    file_excalidraw_sessions: HashMap<FileResourceKey, FileExcalidrawSession>,
    pending_excalidraw_asset_uploads: HashMap<Uuid, ExcalidrawAssetUpload>,
    browser_sessions: HashMap<TabId, BrowserPaneSession>,
    terminal_sessions: HashMap<Uuid, Entity<terminal_view::TerminalSession>>,
    pending_codemirror_find_requests: HashSet<FileResourceKey>,
    current_dark: bool,
    file_document_list_states: RefCell<HashMap<FileResourceKey, ListState>>,
    file_search_input: Entity<TextInput>,
    file_search_match_case: bool,
    file_search_sort: SearchSort,
    file_search_sort_menu_open: bool,
    review_target_menu: Option<ReviewTargetMenu>,
    review_target_search: Option<Entity<TextInput>>,
    review_target_query: String,
    review_target_press_dismissed: bool,
    file_search_debounce_generation: u64,
    file_search_suggestion_debounce_generation: u64,
    /// Selected row of the suggestion list; `None` selects the first row.
    file_search_selected_suggestion: Option<usize>,
    file_search_suggestion_scroll: ScrollHandle,
    file_search_dismissed_suggestion_query: Option<String>,
    file_search_collapsed: HashSet<String>,
    file_search_history: Vec<String>,
    file_reveal_lines: RefCell<HashMap<FileResourceKey, usize>>,
    file_reveal_columns: RefCell<HashMap<FileResourceKey, usize>>,
    file_tree_expanded: HashMap<backend_protocol::WorkspaceScope, HashSet<String>>,
    file_tree_selected: Option<(backend_protocol::WorkspaceScope, String)>,
    file_tree_keyboard_focus: Option<(backend_protocol::WorkspaceScope, String)>,
    file_tree_selected_paths: HashMap<backend_protocol::WorkspaceScope, Vec<String>>,
    file_tree_selection_anchor: Option<(backend_protocol::WorkspaceScope, String)>,
    pending_file_tree_reveal: Option<(backend_protocol::WorkspaceScope, String)>,
    file_tree_list_states: RefCell<HashMap<backend_protocol::WorkspaceScope, ListState>>,
    file_tree_reveals:
        RefCell<HashMap<backend_protocol::WorkspaceScope, crate::motion::RevealTracker<String>>>,
    pending_tab_focus: Option<TabId>,
    file_tree_focus: FocusHandle,
    right_panel_segment_focus: FocusHandle,
    capture_panel_open: bool,
    right_panel_focused_index: usize,
    file_tree_typeahead: String,
    file_tree_typeahead_at: Option<Tick>,
    file_tree_context_menu: Option<FileTreeContextMenu>,
    pending_file_delete: Option<PendingFileDelete>,
    pending_file_move: Option<PendingFileMove>,
    pending_file_rename: Option<PendingFileRename>,
    pending_created_entry_rename: Option<(backend_protocol::ProjectId, String)>,
    file_tree_rename_blur: Option<Subscription>,
    file_tree_run_all: HashSet<backend_protocol::RunId>,
    /// The run whose Files scope menu (Changed / All files) is open.
    file_tree_scope_menu: Option<backend_protocol::RunId>,
    file_tree_scope_press_dismissed: bool,
    file_tree_changed_paths: HashMap<backend_protocol::RunId, Vec<String>>,
    file_tree_held_scope: Cell<Option<backend_protocol::WorkspaceScope>>,
    file_tree_attached_roots:
        HashMap<backend_protocol::ProjectId, Vec<crate::files_state::AttachedWorkspaceRoot>>,
    file_tree_collapsed_roots: HashSet<backend_protocol::WorkspaceScope>,
    file_tree_active_file: Option<FileResourceKey>,
    file_tree_drag_hover: Option<(backend_protocol::WorkspaceScope, String, Tick)>,
    pending_workspace_file_operations: HashMap<Uuid, WorkspaceFileOperation>,
    expanded_diff_files: HashSet<(backend_protocol::GitScope, String)>,
    unified_diff_scopes: HashSet<backend_protocol::GitScope>,
    diff_render_cache: RefCell<crate::diff_model::DiffCache>,
    expanded_diff_context: HashSet<(backend_protocol::GitScope, String, usize)>,
    diff_line_list_states:
        RefCell<HashMap<(backend_protocol::GitScope, String), render::DiffRowsState>>,
    /// Draft line comments per repository scope, until they are sent back.
    review_drafts: review_comments::ReviewDrafts,
    /// Diff lines being picked by a drag in the gutter.
    review_selection: Option<review_comments::ReviewLineSelection>,
    /// The open inline comment box.
    review_composer: Option<review_comments::ReviewComposer>,
    review_tray_collapsed: HashSet<backend_protocol::GitScope>,
    /// Focus of the diff viewer, so its keyboard shortcuts reach it.
    review_panel_focus: FocusHandle,
    diff_list_states: RefCell<HashMap<backend_protocol::GitScope, ListState>>,
    diff_reveal: Option<DiffRevealRequest>,
    diff_reveal_sequence: u64,
    diff_reveal_started_token: u64,
    toast: Option<ShellToast>,
    toast_generation: u64,
    render_failure: Option<RenderFailure>,
    render_error_count: u32,
    #[cfg(debug_assertions)]
    e2e_render_panic_pending: bool,
    /// Shows file views without the native editor (end-to-end runs).
    e2e_native_editor_fallback: bool,
    canonical_path: Option<fn(&Path) -> PathBuf>,
    previous_panic_report: Option<String>,
    pending_destructive_action: Option<PendingDestructiveAction>,
    confirmation_focus: ConfirmationButton,
    merge_success_generations: HashMap<backend_protocol::GitScope, u64>,
    composer_tools_menu: Option<TabId>,
    /// The session whose conflict tray has its "more actions" menu open.
    conflict_menu: Option<TabId>,
    /// Sessions whose conflict tray lists the conflicted files.
    conflict_files_expanded: HashSet<TabId>,
    references_popover: Option<TabId>,
    cli_status_menu_open: bool,
    cli_status_anchor: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    cli_registration: crate::agent_status::NativeState<crate::cli_registration::CliInstallStatus>,
    agent_skill: crate::agent_status::NativeState<crate::agent_status::SkillReport>,
    cli_install_copied_until: Option<Tick>,
    release_notes_open: bool,
    /// The title bar's overflow menu (release notes, feedback).
    title_bar_more_open: bool,
    /// The title bar's free span (left, right) in bar coordinates, measured
    /// at paint. The sole pane's tab strip floats inside it.
    title_bar_lane: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// The application the session menu last opened a folder in; conflicts
    /// open in it too.
    open_in_app: crate::open_in::OpenInAppId,
    feedback_popover_open: bool,
    feedback_category: Option<FeedbackCategory>,
    feedback_input: Entity<PromptInput>,
    feedback_sending: bool,
    feedback_error: Option<String>,
    feedback_include_diagnostics: bool,
    /// Composer picks that replace, for the next turn only, the profile a
    /// session tab would otherwise take from its task.
    session_profile_overrides: HashMap<TabId, ExecutorProfileId>,
    /// The profile each task last ran with, as of the latest feed.
    runtime_menu: Option<RuntimeMenuState>,
    runtime_model_queries: HashMap<TabId, String>,
    composer_setting_search_inputs: HashMap<TabId, Entity<PromptInput>>,
    runtime_model_search_inputs: HashMap<TabId, Entity<TextInput>>,
    runtime_menu_scroll: ScrollHandle,
    runtime_menu_reveal_active: Cell<bool>,
    cloud: crate::cloud_sessions::CloudUi,
    remote_hosts: remote_hosts::RemoteHostsUi,
    /// The resident backend: Settings › Backend, the quit confirmation and
    /// the update wait.
    resident: settings::ResidentBackendUi,
    execution_options: HashMap<TabId, ExecutionOptionsState>,
    branch_search_inputs: HashMap<TabId, Entity<TextInput>>,
    execution_menu: Option<ExecutionMenuState>,
    draft_ui_state: serde_json::Map<String, serde_json::Value>,
    drafts_hydrated: bool,
    changed_before_draft_hydration: HashSet<TabId>,
    palette_input: Entity<TextInput>,
    archive_search_input: Entity<TextInput>,
    overview_project_search_input: Entity<TextInput>,
    conversation_model: Entity<conversation::ConversationModel>,
    conversation_views: conversation::ConversationViewState,
    /// Virtualized left-dock history. The row snapshot is keyed by structural
    /// identity so task metadata updates do not discard measured geometry.
    sidebar_search: sidebar::SidebarSearch,
    sidebar_list_state: ListState,
    sidebar_row_cache: RefCell<Rc<Vec<SidebarRow>>>,
    sidebar_session_reveal: RefCell<sidebar::RevealGate<backend_protocol::TaskId>>,
    sidebar_project_reveal: RefCell<sidebar::RevealGate<backend_protocol::ProjectId>>,
    sidebar_follow: Cell<sidebar::SidebarFollow>,
    sidebar_group_reveals: RefCell<crate::motion::RevealTracker<sidebar::SidebarGroupKey>>,
    sidebar_rows_fingerprint: Cell<Option<u64>>,
    sidebar_rows_snapshot: RefCell<Rc<Vec<SidebarRow>>>,
    sidebar_row_ancestry: RefCell<Rc<Vec<Vec<sidebar::SidebarGroupKey>>>>,
    sidebar_delegation_tree: RefCell<Rc<crate::relation_connector::DelegationTree>>,
    sidebar_visible_tasks: session::TaskListMemo<SidebarVisibleInputs>,
    sidebar_sorted_tasks: session::TaskListMemo<(u64, crate::session_preferences::ProjectSortMode)>,
    /// The window's session data, which the session views subscribe to.
    sessions: Entity<session::SessionStore>,
    /// The backend settings, which the views showing them subscribe to.
    settings: Entity<settings::SettingsStore>,
    /// What the window knows about the coding agents, which the views
    /// showing agents subscribe to.
    agents: Entity<settings::AgentStore>,
    /// The language every view draws in, as the settings store last said.
    locale: Locale,
    session_ui: session::SessionUi,
    session_cards: session_cards::SessionCards,
    inbox_panel: session_cards::InboxPanelState,
    automations: automations::AutomationsUi,
    issues: issues::IssuesUi,
    session_icon_picker: Option<TaskId>,
    workspace_ui: WorkspaceUiState,
    workspace_ui_writer: persistence::WorkspaceUiWriter,
    /// The process's beta switches.
    beta: crate::beta_features::BetaSwitches,
    /// Where the host keeps crash reports, if it keeps any.
    crash_report_location: Option<String>,
    /// The locale last reported to the host.
    reported_locale: Option<Locale>,
    terminal_snapshot_directory: Option<PathBuf>,
    performance: Option<Rc<dyn crate::performance_host::PerformanceHost>>,
    /// The stored copy of this window's app settings.
    settings_document: crate::stored_document::StoredDocument<::settings::AppSettings>,
    original_workspace_ui_migration_pending: bool,
    project_persistence_key: String,
    /// This window's feed; the window is its only reader.
    feed: crate::services::UiFeedReceiver,
    #[cfg(feature = "parity-probe")]
    parity: parity::ParityState,
    startup_metadata_applied: bool,
    resize_drag: Option<ResizeDrag>,
    resize_handles: right_dock::ResizeHandleState,
    left_dock_transition: Option<DockVisibilityTransition>,
    right_dock_transition: Option<DockVisibilityTransition>,
    dock_transition_generation: u64,

    directories: directory_map::DirectoryUiState,
    right_panel_hovered_index: Option<usize>,
    right_panel_hover_pill_index: Option<usize>,
    pointer_position: Point<Pixels>,
    tooltip: ui_core::TooltipTracker,
    /// The rectangle of the element the tooltip belongs to, published by that
    /// element while it is hovered. Tooltips hang off their trigger instead of
    /// trailing the pointer around.
    tooltip_anchor: Bounds<Pixels>,
    palette_preview_generation: u64,
    sidebar_preview_generation: u64,
    /// The session row the pointer is over. Its trailing status swaps for the
    /// row actions, so the swap needs a rendered state rather than a hover
    /// style (hover refinements never reach layout).
    sidebar_hovered_session: Option<TaskId>,
    sidebar_preview_target: Option<TaskId>,
    sidebar_preview_visible: Option<TaskId>,
    sidebar_preview_last_exchange: RefCell<Option<backend_protocol::TaskLastMessageResponse>>,
    sidebar_preview_anchor: SessionPreviewAnchor,
    sidebar_preview_selected_session: Option<Uuid>,
    sidebar_preview_turn_generation: u64,
    tab_context_menu: Option<TabContextMenu>,
    sidebar_project_menu: Option<SidebarProjectMenu>,
    session_menu: Option<SessionMenu>,
    /// Each session header's window bounds, measured at paint outside the
    /// header's cached region so they follow pane resizes. The header's `⋯`
    /// hangs the session menu from them.
    session_header_bounds: Rc<RefCell<HashMap<TabId, Bounds<Pixels>>>>,
    archive_list: Option<archive_list::ArchiveList>,
    /// Window y the popover hangs from, taken from the trigger when the
    /// popover opens so it stays put while the pointer moves.
    archive_popover_anchor_y: Pixels,
    /// Row the keyboard selection is on. The pointer only hovers rows.
    archive_popover_active_index: usize,
    archive_popover_pressed: Option<ArchiveRowButton>,
    archive_popover_press_transition: Option<ArchivePressTransition>,
    archive_popover_press_generation: u64,
    archive_popover_scroll: gpui::UniformListScrollHandle,
    palette_results_scroll: ScrollHandle,
    /// Set by a keyboard move in the palette so the next render scrolls the
    /// highlighted row into view, as the reference's `scrollIntoView` does.
    palette_reveal_active: Cell<bool>,
    /// The composer's @ / slash suggestion list; at most one is open.
    composer_popover_scroll: gpui::UniformListScrollHandle,
    /// Sessions the `@` popover suggests, derived once per feed and query.
    composer_session_matcher: RefCell<composer::SessionMatcher>,
    composer_popover_reveal_active: Cell<bool>,
    /// Archive state of each task when the feed last reported it.
    archive_observation: crate::session_grouping::ArchiveObservation,
    /// Which sessions the tabs show the server confirmed archived, and which
    /// it is being asked about (see `reconcile_session_tabs`).
    session_tab_check: crate::session_grouping::SessionTabCheck,
    collapsed_projects: HashSet<backend_protocol::ProjectId>,
    /// Long session lists unfolded past their preview with "Show N more".
    /// Session-scoped, like per-project collapse.
    unfolded_session_lists: HashSet<sidebar::SidebarFoldKey>,
    collapsed_session_groups: HashSet<String>,
    /// Delegating sessions whose nested sessions are folded away. Session-scoped,
    /// like per-project collapse: it is browsing state, not a preference.
    collapsed_delegations: HashSet<TaskId>,
    /// Per session, the update its references were last requested for: a
    /// session gains a delegation or a reference when it changes.
    relation_refs_requested: RefCell<HashMap<TaskId, chrono::DateTime<chrono::Utc>>>,
    /// Last session row entered, retained across headers and row gaps until
    /// the pointer leaves the session list.
    sidebar_relation_hovered_session: Option<TaskId>,
    sidebar_customize: Option<sidebar_customize::SidebarCustomizeMenu>,
    project_switcher_open: bool,
    /// Where the control that opened the project switcher was pressed.
    project_switcher_anchor: Point<Pixels>,
    project_switcher_active_index: usize,
    overview_project_switcher_open: bool,
    overview_project_switcher_active_index: usize,
    overview_project_switcher_query: String,
    /// The platform folder dialog for opening a workspace is showing.
    workspace_folder_prompt_open: bool,
    header_focus: RefCell<HashMap<String, FocusHandle>>,
    observed_search_focus: Option<FocusHandle>,
    search_focus_subscriptions: Vec<Subscription>,
    document_selection: crate::document_selection::SharedDocumentSelection,
    startup_workspace_resolved: bool,
    reopening_workspace: bool,
    empty_pane_drafts: HashMap<PaneId, Tab>,
    pane_drop_preview: Option<(PaneId, DropEdge)>,
    project_open_pending: Option<String>,
    project_open_error: Option<String>,
    workspace_leader_deadline: Option<Tick>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    metrics: LaunchMetrics,
    performance_script_started: bool,
    /// Frame attribution while a performance scenario drives input.
    performance_activity: Option<&'static str>,
}

impl ChroShell {
    /// Wall-clock milliseconds since the Unix epoch; 0 before the epoch.
    pub(crate) fn now_millis(&self) -> u64 {
        u64::try_from(self.clock.unix_millis()).unwrap_or_default()
    }
}

mod accessibility;
mod archive_list;
mod automations;
mod backend_lifecycle;
mod browser;
mod cloud;
mod composer;
mod confirmation;
mod controller;
mod conversation;
mod dictation;
mod directory_map;
mod edge;
mod edge_chrome;
mod edge_platform;
mod focus_bar;
pub use edge_platform::EdgePlatform;
mod edge_settings;
mod edge_side_panel;
mod edge_talk;
mod file;
#[path = "file/annotations.rs"]
mod file_annotations;
#[path = "file/changes.rs"]
mod file_changes;
#[path = "file/render_support.rs"]
mod file_render_support;
mod helpers;
pub mod host;
mod issues;
mod palette;
#[path = "palette/render.rs"]
mod palette_render;
#[cfg(feature = "parity-probe")]
mod parity;
mod performance;
mod polish;
mod regions;
pub(crate) use accessibility::painted::{laid_out, LaidOutScope, PaintedNodes};
mod remote_hosts;
mod review_comments;
pub(crate) use regions::probe_region;
mod render;
mod right_dock;
mod session;
mod session_cards;
mod session_menu;
#[cfg(test)]
pub(crate) mod test_host;
use session_cards::SessionCardTarget;
#[path = "session/interactions.rs"]
mod session_interactions;
mod settings;
#[path = "settings/state.rs"]
mod settings_state;
mod sidebar;
mod sidebar_customize;
mod surface_events;
mod text_util;
pub(crate) mod window_frame;
mod workspace;
mod zoom;
use file::*;
use helpers::*;
use sidebar::*;
#[cfg(test)]
mod tests;
