use std::cell::{Cell, OnceCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use ::workspace::TabId;
use backend_protocol::TaskId;
use gpui::{ListOffset, ListState, Pixels, Point, WeakEntity};
use ui_core::host::Tick;

use crate::mermaid::MermaidDiagram;
use crate::shell::ChroShell;

use super::presentation::{turn_top_row, RichConversationRow, RichConversationRowKind};
use super::selection::{ConversationSelection, SharedSelectionRegistry};
use super::session_mention::SessionSlugCandidate;

#[derive(Clone, Debug, Default)]
pub(in crate::shell) struct ConversationFindState {
    pub(in crate::shell) open: bool,
    pub(in crate::shell) query: String,
    pub(in crate::shell) active_index: usize,
    pub(in crate::shell) has_navigated: bool,
    /// One row index per textual occurrence. Multiple matches in one turn
    /// intentionally repeat the row so the count mirrors native find.
    pub(in crate::shell) matches: Vec<usize>,
}

/// The transcript's context menu, anchored where the pointer opened it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ConversationContextMenu {
    pub(in crate::shell) tab_id: TabId,
    pub(in crate::shell) position: Point<Pixels>,
    /// Whether Copy has a selection to act on. A context press that lands
    /// outside the selection collapses it, so the menu records the answer at
    /// the moment it opened rather than re-deriving it every frame.
    pub(in crate::shell) has_selection: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationMenuAction {
    Copy,
    SelectAll,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::shell) struct ConversationHistoryAnchor {
    pub(in crate::shell) scroll_top: ListOffset,
    pub(in crate::shell) previous_total: usize,
}

/// The conversation renders through exactly one projection: the rich rows
/// built from display entries. Optimistic prompts join that same projection as
/// a synthesized user entry, so an in-flight message never changes shape once
/// the backend echoes it back.
#[derive(Clone)]
pub(in crate::shell) struct ConversationListContent(
    pub(in crate::shell) Arc<Vec<RichConversationRow>>,
);

impl PartialEq for ConversationListContent {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.as_ref() == other.0.as_ref()
    }
}

fn promote_equal_rows<T: PartialEq>(retained: &mut Arc<Vec<T>>, incoming: &Arc<Vec<T>>) -> bool {
    if Arc::ptr_eq(retained, incoming) {
        return true;
    }
    if retained.as_ref() != incoming.as_ref() {
        return false;
    }
    // Equivalent projections can come from a new model allocation. Adopt it
    // once so future scroll/presentation frames stay on the identity path.
    *retained = incoming.clone();
    true
}

impl ConversationListContent {
    pub(super) fn promote_if_equal(&mut self, incoming: &Self) -> bool {
        promote_equal_rows(&mut self.0, &incoming.0)
    }
}

#[cfg(test)]
pub(in crate::shell) fn changed_slice_range<T: PartialEq>(
    previous: &[T],
    next: &[T],
) -> Option<Range<usize>> {
    changed_slice_splice(previous, next)
        .and_then(|(removed, added)| (added > 0).then_some(removed.start..removed.start + added))
}

/// Replace only the changed middle, retaining measurements for both sides.
pub(super) fn changed_slice_splice<T: PartialEq>(
    previous: &[T],
    next: &[T],
) -> Option<(Range<usize>, usize)> {
    if std::ptr::eq(previous, next) {
        return None;
    }
    let prefix = previous
        .iter()
        .zip(next)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_end = previous.len() - suffix;
    let count = next.len() - prefix - suffix;
    (prefix != old_end || count != 0).then_some((prefix..old_end, count))
}

pub(super) fn apply_row_splice(state: &ListState, removed: Range<usize>, added: usize) {
    let top = state.logical_scroll_top();
    let keep_offset = removed.len() == added && removed.contains(&top.item_ix);
    state.splice(removed, added);
    // Updating text in the row being read must not snap to that row's top.
    // Structural inserts/deletions use GPUI's own logical-anchor adjustment.
    if keep_offset {
        state.scroll_to(top);
    }
}

pub(in crate::shell) struct ConversationRowProjection {
    pub(in crate::shell) entries: Arc<Vec<backend_protocol::DisplayEntry>>,
    pub(in crate::shell) start: usize,
    pub(in crate::shell) allow_fork: bool,
    /// The automation timeline the rows were arranged by, if any.
    pub(in crate::shell) timeline: Option<u64>,
    pub(in crate::shell) rows: Arc<Vec<RichConversationRow>>,
    navigation: OnceCell<Arc<Vec<ConversationNavTurn>>>,
}

/// One turn on the navigation rail: the prompt's row and label, and the
/// turn's final answer, which the rail turns into a preview only on hover.
#[derive(Clone)]
pub(in crate::shell) struct ConversationNavTurn {
    pub(in crate::shell) row: usize,
    pub(in crate::shell) prompt: String,
    pub(in crate::shell) reply: Option<Arc<backend_protocol::DisplayEntry>>,
}

impl ConversationNavTurn {
    pub(in crate::shell) fn reply_preview(&self) -> String {
        self.reply
            .as_ref()
            .and_then(|entry| entry.normalized())
            .map(|entry| super::markdown::conversation_reply_preview(&entry.content))
            .unwrap_or_default()
    }
}

fn assistant_message(row: &RichConversationRow) -> Option<&Arc<backend_protocol::DisplayEntry>> {
    let (RichConversationRowKind::AssistantBlock { entry, .. }
    | RichConversationRowKind::Entry { entry, .. }) = &row.kind
    else {
        return None;
    };
    entry
        .normalized()
        .is_some_and(|normalized| {
            matches!(
                normalized.entry_type,
                backend_protocol::NormalizedEntryType::AssistantMessage
            )
        })
        .then_some(entry)
}

impl ConversationRowProjection {
    pub(in crate::shell) fn new(
        entries: Arc<Vec<backend_protocol::DisplayEntry>>,
        start: usize,
        allow_fork: bool,
        timeline: Option<u64>,
        rows: Arc<Vec<RichConversationRow>>,
    ) -> Self {
        Self {
            entries,
            start,
            allow_fork,
            timeline,
            rows,
            navigation: OnceCell::new(),
        }
    }

    pub(in crate::shell) fn nav_items(&self) -> Arc<Vec<ConversationNavTurn>> {
        self.navigation
            .get_or_init(|| {
                let mut turns: Vec<ConversationNavTurn> = Vec::new();
                for (index, row) in self.rows.iter().enumerate() {
                    if let RichConversationRowKind::User(entry) = &row.kind {
                        if let Some(entry) = entry.normalized() {
                            turns.push(ConversationNavTurn {
                                row: turn_top_row(&self.rows, index),
                                prompt: super::markdown::conversation_nav_label(&entry.content),
                                reply: None,
                            });
                        }
                    } else if let (Some(turn), Some(entry)) =
                        (turns.last_mut(), assistant_message(row))
                    {
                        // The last answer of a turn is its conclusion.
                        turn.reply = Some(entry.clone());
                    }
                }
                Arc::new(turns)
            })
            .clone()
    }

    pub(in crate::shell) fn matches(
        &self,
        entries: &Arc<Vec<backend_protocol::DisplayEntry>>,
        start: usize,
        allow_fork: bool,
        timeline: Option<u64>,
    ) -> bool {
        self.allow_fork == allow_fork
            && self.timeline == timeline
            && self.start == start
            && (Arc::ptr_eq(&self.entries, entries) || self.entries[start..] == entries[start..])
    }
}

pub(in crate::shell) struct ConversationListView {
    pub(super) last_rendered_content: Option<ConversationListContent>,
    pub(super) renders: u64,
    pub(super) subscriptions: Vec<gpui::Subscription>,
    pub(in crate::shell) tab_id: TabId,
    pub(in crate::shell) shell: WeakEntity<ChroShell>,
    pub(in crate::shell) state: ListState,
    pub(in crate::shell) content: ConversationListContent,
    pub(in crate::shell) registry: SharedSelectionRegistry,
    pub(in crate::shell) active_find_row: Option<usize>,
    pub(in crate::shell) selection: Option<ConversationSelection>,
    pub(in crate::shell) can_load_earlier: bool,
    pub(in crate::shell) anchored: bool,
    pub(in crate::shell) anchor_row: Option<usize>,
    pub(in crate::shell) anchor_end_space: Pixels,
    pub(in crate::shell) anchor_following: Rc<Cell<bool>>,
    pub(in crate::shell) scroll_is_scrolled: Rc<Cell<bool>>,
    pub(super) previous_top: Rc<Cell<f32>>,
    pub(super) reset_scroll_baseline: Rc<Cell<bool>>,
    pub(super) keyboard_motion: Option<KeyboardMotion>,
    pub(super) center_row: Rc<Cell<Option<usize>>>,
    pub(super) pending_keyboard: Rc<Cell<Option<KeyboardScroll>>>,
    pub(super) pending_navigation: Rc<Cell<Option<usize>>>,
    pub(super) header_frame: Rc<super::sticky::HeaderFrame>,
    pub(super) bottom_presence: crate::motion::SurfaceStore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ConversationListPresentation {
    pub(in crate::shell) active_find_row: Option<usize>,
    pub(in crate::shell) selection: Option<ConversationSelection>,
    pub(in crate::shell) can_load_earlier: bool,
    pub(in crate::shell) anchored: bool,
    pub(in crate::shell) anchor_row: Option<usize>,
}

pub(super) struct ConversationRowPresentation {
    pub latest_plan: Option<usize>,
    pub settled_work: bool,
    pub active_find: bool,
    pub can_load_earlier: bool,
    pub header_frame: Rc<super::sticky::HeaderFrame>,
}

pub(in crate::shell) struct ConversationMessageNavView {
    pub(super) tick_motion: Vec<crate::motion::ValueTween<2>>,
    pub(super) tick_geometry: Option<(usize, u32, u32, Arc<Vec<f32>>)>,
    pub(in crate::shell) tab_id: TabId,
    pub(in crate::shell) shell: WeakEntity<ChroShell>,
    pub(in crate::shell) state: ListState,
    pub(in crate::shell) items: Arc<Vec<ConversationNavTurn>>,
    pub(super) presence: crate::motion::SurfaceStore,
    /// The tick under the pointer, as an index into `items`.
    pub(super) hovered_tick: Option<usize>,
    /// Whether the pointer is on the preview card, which keeps it open.
    pub(super) card_hovered: bool,
    /// The turn the card shows, kept while the pointer crosses onto it.
    pub(super) previewed: Option<usize>,
}

#[derive(Clone)]
pub(in crate::shell) struct ConversationEntryRenderContext<'a> {
    pub(in crate::shell) show_actions: bool,
    pub(in crate::shell) allow_fork: bool,
    pub(in crate::shell) turn_timestamp: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub(in crate::shell) struct ThinkingSegmentPresentation<'a> {
    pub latest_plan: Option<usize>,
    pub(in crate::shell) live: bool,
    pub(in crate::shell) awaiting_approval: bool,
    pub(in crate::shell) label: Option<&'a str>,
    /// The section stands for all the work of a settled turn.
    pub(in crate::shell) settled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) struct MessageActionTransition {
    pub(in crate::shell) visible: bool,
    pub(in crate::shell) generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ApprovalQuestionTransition {
    pub(in crate::shell) from_height: f32,
    pub(in crate::shell) to_index: usize,
    pub(in crate::shell) to_height: Option<f32>,
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) started: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ApprovalSelectionBoundaryKind {
    Merge,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ApprovalSelectionBoundaryTransition {
    pub(in crate::shell) kind: ApprovalSelectionBoundaryKind,
    pub(in crate::shell) gap_index: usize,
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) started_at: Tick,
    pub(in crate::shell) from_coverage: f32,
    pub(in crate::shell) from_inner_radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ApprovalRowGeometry {
    pub(in crate::shell) top: f32,
    pub(in crate::shell) left: f32,
    pub(in crate::shell) width: f32,
    pub(in crate::shell) height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ApprovalHoverTransition {
    pub(in crate::shell) from_row: Option<usize>,
    pub(in crate::shell) to_row: Option<usize>,
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) started_at: Tick,
    pub(in crate::shell) from_geometry: Option<ApprovalRowGeometry>,
    pub(in crate::shell) from_opacity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct ThinkingDisclosureTransition {
    pub(in crate::shell) expanded: bool,
    pub(in crate::shell) height: Option<f32>,
    pub(in crate::shell) generation: u64,
    pub(in crate::shell) started: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationLinkAction {
    External(String),
    Anchor {
        target: String,
        owner_row: Option<usize>,
    },
    File(String),
    /// A session named by its slug. `agent` is set when the mention's text
    /// holds room for that agent's logo at the start of the link.
    Session {
        task_id: TaskId,
        agent: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ConversationLink {
    pub(in crate::shell) hit_range: Range<usize>,
    pub(in crate::shell) action: ConversationLinkAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationMarkdownImage {
    Loading {
        label: String,
    },
    Ready {
        url: String,
        label: String,
        format: Option<String>,
    },
    Missing {
        label: String,
    },
    /// An image the agent wrote into its reply, shown at reading size since it
    /// is the content rather than a reference to it. A local file carries the
    /// path it opens in the editor.
    Content {
        url: String,
        label: String,
        open_path: Option<String>,
    },
}

/// Whether a local image is still resolving, confirmed missing, or loadable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ResolvedLocalImage {
    Pending,
    Missing,
    Found { url: String, absolute_path: String },
}

/// The browser original renders CommonMark/GFM blocks, rather than treating
/// every source line as an independent row.  Keep that distinction explicit
/// in the native renderer so soft paragraph breaks, fenced code, lists, quotes
/// and tables retain their original grouping and spacing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationMarkdownBlock {
    Paragraph(String),
    Footnote {
        anchor: String,
        number: String,
        source: String,
    },
    Heading {
        level: u8,
        source: String,
    },
    List(Vec<usize>),
    Quote(Vec<usize>),
    Code {
        language: String,
        body: String,
    },
    Image(usize),
    Table(Vec<usize>),
    HorizontalRule,
}

pub(in crate::shell) struct ConversationMarkdownDocument {
    pub(in crate::shell) content_hash: u64,
    pub(in crate::shell) content: Arc<str>,
    pub(in crate::shell) document: parser::VaultDocument,
    pub(in crate::shell) blocks: Arc<[ConversationMarkdownBlock]>,
}

// Parsed documents are a deterministic projection of `content`. Comparing the
// source keeps render-cache equality cheap without requiring the parser's
// internal tree to expose structural equality.
impl PartialEq for ConversationMarkdownDocument {
    fn eq(&self, other: &Self) -> bool {
        self.content_hash == other.content_hash && self.content == other.content
    }
}

impl Eq for ConversationMarkdownDocument {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationInlineStyle {
    Body,
    Bold,
    Emphasis,
    Code,
    CodeLink,
    Strike,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ConversationInlineRun {
    pub(in crate::shell) range: Range<usize>,
    pub(in crate::shell) style: ConversationInlineStyle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ConversationInlineText {
    pub(in crate::shell) text: String,
    pub(in crate::shell) runs: Vec<ConversationInlineRun>,
    pub(in crate::shell) links: Vec<ConversationLink>,
    pub(in crate::shell) slug_candidates: Vec<SessionSlugCandidate>,
}

#[derive(Clone)]
pub(in crate::shell) struct ExpandedMermaidState {
    pub(in crate::shell) identity: String,
    pub(in crate::shell) diagram: MermaidDiagram,
    /// The diagram's zoom, 1.0 at its natural size.
    pub(in crate::shell) scale: f32,
    /// The modal's scroll area, so a pinch keeps the point under the pointer.
    pub(in crate::shell) scroll: gpui::ScrollHandle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationInlinePiece {
    Text(ConversationInlineText),
    Image { alt: String, url: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ConversationForkOriginState {
    pub(in crate::shell) source_task_id: TaskId,
    pub(in crate::shell) anchor_run_id: Option<backend_protocol::RunId>,
    pub(in crate::shell) mode: String,
    pub(in crate::shell) label: Option<String>,
}

pub(super) struct KeyboardMotion {
    pub from: f32,
    pub to: f32,
    pub started_at: Tick,
    pub last_position: f32,
}

/// A keyboard scroll of the transcript, as a browser scrolls the document
/// when no field has focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum KeyboardScroll {
    By(Pixels),
    Start,
    End,
}

/// WebKit's arrow-key step.
const KEYBOARD_LINE_STEP: f32 = 40.0;
/// WebKit pages by 87.5% of the viewport, keeping at most 40px of overlap.
const PAGE_FRACTION: f32 = 0.875;
const PAGE_MAX_OVERLAP: f32 = 40.0;

pub(in crate::shell) fn keyboard_scroll(
    key: &str,
    modifiers: gpui::Modifiers,
    viewport_height: Pixels,
) -> Option<KeyboardScroll> {
    if modifiers.control || modifiers.alt || modifiers.function {
        return None;
    }
    let viewport = f32::from(viewport_height);
    let page = (viewport * PAGE_FRACTION).max(viewport - PAGE_MAX_OVERLAP);
    let by = |distance: f32| Some(KeyboardScroll::By(gpui::px(distance)));
    match (key, modifiers.platform, modifiers.shift) {
        ("up", false, false) => by(-KEYBOARD_LINE_STEP),
        ("down", false, false) => by(KEYBOARD_LINE_STEP),
        ("pageup", false, _) | ("space", false, true) => by(-page),
        ("pagedown", false, _) | ("space", false, false) => by(page),
        ("home", false, _) | ("up", true, false) => Some(KeyboardScroll::Start),
        ("end", false, _) | ("down", true, false) => Some(KeyboardScroll::End),
        _ => None,
    }
}

#[cfg(test)]
mod keyboard_scroll_tests {
    use super::*;
    use gpui::{px, Modifiers};

    #[test]
    fn navigation_keys_scroll_like_webkit() {
        let none = Modifiers::default();
        let viewport = px(800.0);
        assert_eq!(
            keyboard_scroll("down", none, viewport),
            Some(KeyboardScroll::By(px(40.0)))
        );
        assert_eq!(
            keyboard_scroll("up", none, viewport),
            Some(KeyboardScroll::By(px(-40.0)))
        );
        // max(87.5% of 800, 800 - 40)
        assert_eq!(
            keyboard_scroll("pagedown", none, viewport),
            Some(KeyboardScroll::By(px(760.0)))
        );
        assert_eq!(
            keyboard_scroll("space", none, viewport),
            Some(KeyboardScroll::By(px(760.0)))
        );
        assert_eq!(
            keyboard_scroll("space", Modifiers::shift(), viewport),
            Some(KeyboardScroll::By(px(-760.0)))
        );
        // A short viewport pages by its 87.5% fraction instead.
        assert_eq!(
            keyboard_scroll("pageup", none, px(200.0)),
            Some(KeyboardScroll::By(px(-175.0)))
        );
        assert_eq!(
            keyboard_scroll("home", none, viewport),
            Some(KeyboardScroll::Start)
        );
        assert_eq!(
            keyboard_scroll("down", Modifiers::command(), viewport),
            Some(KeyboardScroll::End)
        );
        assert_eq!(keyboard_scroll("down", Modifiers::alt(), viewport), None);
        assert_eq!(keyboard_scroll("a", none, viewport), None);
    }
}

#[cfg(test)]
mod equivalent_shared_rows_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counted(u8, Arc<AtomicUsize>);
    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0 == other.0
        }
    }
    #[test]
    fn equivalent_shared_rows_promote_after_one_comparison() {
        let comparisons = Arc::new(AtomicUsize::new(0));
        let rows = |value| Arc::new(vec![Counted(value, comparisons.clone())]);
        let mut retained = rows(1);
        let incoming = rows(1);
        assert!(promote_equal_rows(&mut retained, &incoming));
        assert_eq!(comparisons.swap(0, Ordering::Relaxed), 1);
        for _ in 0..120 {
            assert!(promote_equal_rows(&mut retained, &incoming));
        }
        assert_eq!(
            comparisons.swap(0, Ordering::Relaxed),
            0,
            "scroll frames must not recompare stable rows"
        );
        let changed = rows(2);
        assert!(!promote_equal_rows(&mut retained, &changed));
        assert_eq!(
            retained[0].0, 1,
            "changed data still needs the ordinary row diff"
        );
    }
    #[test]
    fn equivalent_shared_rows_skip_diff_for_presentation_changes() {
        let comparisons = Arc::new(AtomicUsize::new(0));
        let rows = vec![Counted(1, comparisons.clone())];
        assert_eq!(changed_slice_range(&rows, &rows), None);
        assert_eq!(comparisons.load(Ordering::Relaxed), 0);
    }
}

#[cfg(test)]
mod row_splice_tests {
    use super::*;

    #[test]
    fn folding_a_middle_turn_preserves_both_sides_measurements() {
        let previous: Vec<_> = (0..8501).collect();
        let mut next = previous.clone();
        next.splice(4000..4010, [10000]);
        let (removed, added) = changed_slice_splice(&previous, &next).unwrap();
        assert_eq!((removed.clone(), added), (4000..4010, 1));
        let mut retained_heights: Vec<_> = previous.iter().copied().map(Some).collect();
        retained_heights.splice(removed, std::iter::repeat_n(None, added));
        assert_eq!(retained_heights.len(), next.len());
        for (index, row) in next.iter().enumerate() {
            assert_eq!(retained_heights[index], (*row != 10000).then_some(*row));
        }
        assert_eq!(retained_heights.iter().filter(|h| h.is_none()).count(), 1);
    }

    #[test]
    fn expanding_a_middle_turn_moves_suffix_measurements_with_their_rows() {
        let previous = vec![10, 20, 30, 40];
        let next = vec![10, 20, 21, 22, 30, 40];
        assert_eq!(changed_slice_splice(&previous, &next), Some((2..2, 2)));
        assert_eq!(changed_slice_splice(&next, &previous), Some((2..4, 0)));
        assert_eq!(changed_slice_splice(&previous, &previous), None);
        assert_eq!(changed_slice_splice(&[10, 20], &[10, 21]), Some((1..2, 1)));
        assert_eq!(changed_slice_splice::<i32>(&[], &[]), None);
        assert_eq!(changed_slice_splice(&[], &[10]), Some((0..0, 1)));
        assert_eq!(changed_slice_splice(&[10], &[]), Some((0..1, 0)));
    }

    #[test]
    fn both_list_modes_keep_the_reader_on_the_same_suffix_row() {
        let offset = |state: &ListState| {
            let top = state.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        for alignment in [gpui::ListAlignment::Top, gpui::ListAlignment::Bottom] {
            let state = ListState::new(8501, alignment, gpui::px(0.));
            state.scroll_to(ListOffset {
                item_ix: 5000,
                offset_in_item: gpui::px(37.),
            });
            apply_row_splice(&state, 4000..4010, 1);
            assert_eq!(state.item_count(), 8492);
            assert_eq!(offset(&state), (4991, gpui::px(37.)));
            apply_row_splice(&state, 4000..4001, 10);
            assert_eq!(offset(&state), (5000, gpui::px(37.)));
            apply_row_splice(&state, 5000..5001, 1);
            assert_eq!(offset(&state), (5000, gpui::px(37.)));
        }
    }
}
