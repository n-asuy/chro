//! Pointer-driven text selection over the virtualized conversation list.
//!
//! The conversation is a GPUI `list` whose rows are rebuilt every frame, so a
//! selection cannot hold element handles. Instead every selectable text
//! segment claims an ordinal while its row renders (render order is
//! deterministic for a given row), and a zero-size probe painted with the row
//! records the segment's [`TextLayout`] once the glyphs are actually on screen.
//! Pointer positions resolve against those painted layouts; the selection
//! itself is stored as `(row, segment, byte)` coordinates that survive
//! re-renders, scrolling, and streaming updates to unrelated rows.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use ::workspace::TabId;
use gpui::prelude::*;
use gpui::{
    canvas, div, px, AnyElement, App, Bounds, ClipboardItem, Context, HighlightStyle,
    MouseDownEvent, Pixels, Point, SharedString, StyledText, TextLayout,
};
use render_gpui::LineTextHit;

use super::presentation::highlights_with_selection;
use super::session_mention::without_session_mention_logo_room;
use super::types::{ConversationContextMenu, ConversationMenuAction};
use crate::shell::ChroShell;

/// A location inside the selectable text of one conversation tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::shell) struct TextPosition {
    pub(in crate::shell) row: usize,
    pub(in crate::shell) segment: usize,
    pub(in crate::shell) byte: usize,
}

impl TextPosition {
    pub(in crate::shell) fn key(self) -> SegmentKey {
        SegmentKey {
            row: self.row,
            segment: self.segment,
        }
    }
}

/// Identity of one selectable text segment: its list row and render ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::shell) struct SegmentKey {
    pub(in crate::shell) row: usize,
    pub(in crate::shell) segment: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ConversationSelection {
    /// The session-wide Select All command; copies the model projection.
    All,
    /// A pointer selection between two positions in either order.
    Range {
        anchor: TextPosition,
        head: TextPosition,
    },
}

impl ConversationSelection {
    pub(in crate::shell) fn collapsed(position: TextPosition) -> Self {
        Self::Range {
            anchor: position,
            head: position,
        }
    }

    pub(in crate::shell) fn is_empty(&self) -> bool {
        match self {
            Self::All => false,
            Self::Range { anchor, head } => anchor == head,
        }
    }

    pub(in crate::shell) fn with_head(self, head: TextPosition) -> Self {
        match self {
            Self::All => Self::collapsed(head),
            Self::Range { anchor, .. } => Self::Range { anchor, head },
        }
    }

    pub(in crate::shell) fn ordered(&self) -> Option<(TextPosition, TextPosition)> {
        match self {
            Self::All => None,
            Self::Range { anchor, head } => Some(if anchor <= head {
                (*anchor, *head)
            } else {
                (*head, *anchor)
            }),
        }
    }

    /// Whether `position` falls within the selected text, ends included.
    pub(in crate::shell) fn contains(&self, position: TextPosition) -> bool {
        match self.ordered() {
            None => true,
            Some((start, end)) => start <= position && position <= end,
        }
    }

    pub(in crate::shell) fn touches_row(&self, row: usize) -> bool {
        match self.ordered() {
            None => true,
            Some((start, end)) => (start.row..=end.row).contains(&row),
        }
    }

    /// The byte range of `key`'s `text` covered by this selection, or `None`
    /// when the segment is untouched.
    ///
    /// A selection outlives the text it was resolved against: rows shift as
    /// entries stream in and a row's segments are rebuilt every frame, so the
    /// stored byte offsets can land anywhere in the text a segment ordinal
    /// holds later. Snapping them to character boundaries here keeps every
    /// consumer (highlight runs, copy) working with sliceable ranges.
    pub(in crate::shell) fn segment_range(
        &self,
        key: SegmentKey,
        text: &str,
    ) -> Option<Range<usize>> {
        let len = text.len();
        let (start, end) = match self.ordered() {
            None => return (len > 0).then_some(0..len),
            Some(bounds) => bounds,
        };
        if key < start.key() || key > end.key() {
            return None;
        }
        let from = if start.key() == key {
            floor_char_boundary(text, start.byte)
        } else {
            0
        };
        let to = if end.key() == key {
            floor_char_boundary(text, end.byte)
        } else {
            len
        };
        (from < to).then_some(from..to)
    }
}

struct PendingSegment {
    key: SegmentKey,
    layout: TextLayout,
    cell: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
}

struct PaintedSegment {
    cell: Option<Bounds<Pixels>>,
    layout: TextLayout,
    frame: u64,
}

/// Where a claimed segment sits relative to the one before it, which is what
/// copy needs to rebuild the transcript's line structure. A row is a stack of
/// lines, and a line can be several segments wide when it is painted from
/// pieces at different weights, such as an activity step's verb and summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum SegmentJoin {
    /// Opens a line of its own.
    NewLine,
    /// Continues the previous segment's line, one space along.
    SameLine,
    TableRow,
    TableCell,
}

impl SegmentJoin {
    fn separator(self) -> char {
        match self {
            Self::NewLine | Self::TableRow => '\n',
            Self::SameLine => ' ',
            Self::TableCell => '\t',
        }
    }

    fn is_table(self) -> bool {
        matches!(self, Self::TableRow | Self::TableCell)
    }
}

struct Segment {
    text: SharedString,
    join: SegmentJoin,
}

/// Per-tab bookkeeping that maps between pointer positions and text positions.
#[derive(Default)]
pub(in crate::shell) struct SelectionRegistry {
    frame: u64,
    cursor: Option<RowCursor>,
    texts: BTreeMap<SegmentKey, Segment>,
    painted: BTreeMap<SegmentKey, PaintedSegment>,
    /// The pinned copy of a user row shares that row's segment keys, so its
    /// layouts are kept apart: the row keeps painting beneath the copy, and a
    /// pointer resolves against whichever of the two it is over.
    pinned_painted: BTreeMap<SegmentKey, PaintedSegment>,
    sticky_header: Option<(usize, Bounds<Pixels>)>,
}

#[derive(Clone, Copy)]
enum PaintLayer {
    Transcript,
    PinnedHeader,
}

struct RowCursor {
    row: usize,
    next_segment: usize,
    pending: Vec<PendingSegment>,
}

pub(in crate::shell) type SharedSelectionRegistry = Rc<RefCell<SelectionRegistry>>;

impl SelectionRegistry {
    pub(in crate::shell) fn current_row(&self) -> Option<usize> {
        self.cursor.as_ref().map(|cursor| cursor.row)
    }

    /// Start a list frame. Layouts recorded by earlier frames stop resolving
    /// pointer positions until their row paints again.
    pub(in crate::shell) fn begin_frame(&mut self) {
        self.frame += 1;
        self.sticky_header = None;
    }

    pub(super) fn set_sticky_header(&mut self, row: usize, bounds: Bounds<Pixels>) {
        self.sticky_header = Some((row, bounds));
    }

    fn sticky_row_at(&self, position: Point<Pixels>) -> Option<usize> {
        self.sticky_header
            .filter(|(_, bounds)| bounds.contains(&position))
            .map(|(row, _)| row)
    }

    pub(in crate::shell) fn begin_row(&mut self, row: usize) {
        self.cursor = Some(RowCursor {
            row,
            next_segment: 0,
            pending: Vec::new(),
        });
    }

    /// The key the next [`Self::claim`] in this row will receive.
    pub(in crate::shell) fn next_key(&self) -> Option<SegmentKey> {
        self.cursor.as_ref().map(|cursor| SegmentKey {
            row: cursor.row,
            segment: cursor.next_segment,
        })
    }

    /// Claim the next segment ordinal of the row being rendered. Returns
    /// `None` outside a row, which callers treat as "not selectable".
    pub(in crate::shell) fn claim(
        &mut self,
        text: &str,
        join: SegmentJoin,
        layout: TextLayout,
    ) -> Option<SegmentKey> {
        let cursor = self.cursor.as_mut()?;
        let key = SegmentKey {
            row: cursor.row,
            segment: cursor.next_segment,
        };
        cursor.next_segment += 1;
        cursor.pending.push(PendingSegment {
            key,
            layout,
            cell: None,
        });
        match self.texts.get_mut(&key) {
            Some(segment) => {
                if segment.text.as_ref() != text {
                    segment.text = SharedString::from(text.to_string());
                }
                segment.join = join;
            }
            None => {
                self.texts.insert(
                    key,
                    Segment {
                        text: SharedString::from(text.to_string()),
                        join,
                    },
                );
            }
        }
        Some(key)
    }

    /// Attach the cell's full prepaint bounds to its inline pieces. The row
    /// probe snapshots them with the layouts, in the same frame and layer.
    pub(super) fn table_cell_probe(
        &mut self,
        first: SegmentKey,
        column: usize,
    ) -> Option<AnyElement> {
        let join = if column == 0 {
            SegmentJoin::TableRow
        } else {
            SegmentJoin::TableCell
        };
        // Even an empty or image-only cell needs a caret and a TSV field.
        let empty = (self.next_key()? == first).then(|| {
            let text = StyledText::new("");
            self.claim("", join, text.layout().clone());
            text
        });
        let cursor = self.cursor.as_mut()?;
        let cell = Rc::new(Cell::new(None));
        for pending in cursor
            .pending
            .iter_mut()
            .rev()
            .take_while(|item| item.key >= first)
        {
            pending.cell = Some(cell.clone());
            self.texts.get_mut(&pending.key)?.join = if pending.key == first {
                join
            } else {
                SegmentJoin::SameLine
            };
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .children(empty)
                .child(
                    canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .into_any_element(),
        )
    }

    /// Finish the row and return the probe element that records its painted
    /// layouts. The probe must be added to the row so it paints with the text.
    pub(in crate::shell) fn end_row(registry: &SharedSelectionRegistry) -> Option<AnyElement> {
        let cursor = registry.borrow_mut().cursor.take()?;
        let stale = registry
            .borrow()
            .texts
            .range(
                SegmentKey {
                    row: cursor.row,
                    segment: cursor.next_segment,
                }..SegmentKey {
                    row: cursor.row + 1,
                    segment: 0,
                },
            )
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        {
            let mut registry = registry.borrow_mut();
            for key in stale {
                registry.texts.remove(&key);
                registry.painted.remove(&key);
                registry.pinned_painted.remove(&key);
            }
        }
        Self::probe(registry, cursor.pending, PaintLayer::Transcript)
    }

    pub(super) fn take_row_probe(registry: &SharedSelectionRegistry) -> Option<AnyElement> {
        let pending = std::mem::take(&mut registry.borrow_mut().cursor.as_mut()?.pending);
        Self::probe(registry, pending, PaintLayer::Transcript)
    }

    pub(super) fn end_overlay_row(registry: &SharedSelectionRegistry) -> Option<AnyElement> {
        let cursor = registry.borrow_mut().cursor.take()?;
        Self::probe(registry, cursor.pending, PaintLayer::PinnedHeader)
    }

    fn probe(
        registry: &SharedSelectionRegistry,
        pending: Vec<PendingSegment>,
        layer: PaintLayer,
    ) -> Option<AnyElement> {
        if pending.is_empty() {
            return None;
        }
        let probe_registry = registry.clone();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, _, _| probe_registry.borrow_mut().record_painted(pending, layer),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_0()
            .into_any_element(),
        )
    }

    fn record_painted(&mut self, layouts: Vec<PendingSegment>, layer: PaintLayer) {
        let frame = self.frame;
        for PendingSegment { key, layout, cell } in layouts {
            // The painted glyphs are the copy source of record; the render-time
            // text is only a fallback for rows that never reached the screen.
            let painted_text = layout.text();
            if let Some(segment) = self.texts.get_mut(&key) {
                if segment.text.as_ref() != painted_text {
                    segment.text = SharedString::from(painted_text);
                }
            } else {
                self.texts.insert(
                    key,
                    Segment {
                        text: SharedString::from(painted_text),
                        join: SegmentJoin::NewLine,
                    },
                );
            }
            let painted = match layer {
                PaintLayer::Transcript => &mut self.painted,
                PaintLayer::PinnedHeader => &mut self.pinned_painted,
            };
            painted.insert(
                key,
                PaintedSegment {
                    layout,
                    frame,
                    cell: cell.and_then(|cell| cell.get()),
                },
            );
        }
    }

    /// Drop everything known about `rows`; their content changed.
    pub(in crate::shell) fn invalidate_rows(&mut self, rows: Range<usize>) {
        let range = SegmentKey {
            row: rows.start,
            segment: 0,
        }..SegmentKey {
            row: rows.end,
            segment: 0,
        };
        let keys = self
            .texts
            .range(range.clone())
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in keys {
            self.texts.remove(&key);
        }
        for painted in [&mut self.painted, &mut self.pinned_painted] {
            let keys = painted
                .range(range.clone())
                .map(|(key, _)| *key)
                .collect::<Vec<_>>();
            for key in keys {
                painted.remove(&key);
            }
        }
    }

    pub(in crate::shell) fn text(&self, key: SegmentKey) -> Option<&str> {
        self.texts.get(&key).map(|segment| segment.text.as_ref())
    }

    fn painted_layouts(&self) -> impl Iterator<Item = (SegmentKey, &TextLayout)> {
        Self::current(&self.painted, self.frame).map(|(key, painted)| (key, &painted.layout))
    }

    fn current(
        painted: &BTreeMap<SegmentKey, PaintedSegment>,
        frame: u64,
    ) -> impl Iterator<Item = (SegmentKey, &PaintedSegment)> {
        painted
            .iter()
            .filter(move |(_, painted)| painted.frame == frame)
            .map(|(key, painted)| (*key, painted))
    }

    /// The layouts a pointer at `position` can land on: the pinned copy's
    /// while it is over the pinned header, the transcript's everywhere else.
    fn layouts_at(&self, position: Point<Pixels>) -> Vec<(SegmentKey, &PaintedSegment)> {
        let mut layouts: Vec<_> = match self.sticky_row_at(position) {
            Some(row) => Self::current(&self.pinned_painted, self.frame)
                .filter(|(key, _)| key.row == row)
                .collect(),
            None => Self::current(&self.painted, self.frame).collect(),
        };
        if let Some(cell) = layouts
            .iter()
            .find_map(|(_, painted)| painted.cell.filter(|bounds| bounds.contains(&position)))
        {
            layouts.retain(|(_, painted)| painted.cell == Some(cell));
        }
        layouts
    }

    /// Window bounds and byte length of every segment painted this frame.
    pub(in crate::shell) fn painted_segment_bounds(
        &self,
    ) -> Vec<(SegmentKey, Bounds<Pixels>, usize)> {
        self.painted_layouts()
            .map(|(key, layout)| (key, layout.bounds(), layout.len()))
            .collect()
    }

    pub(in crate::shell) fn all_text(&self) -> String {
        join_segments(
            self.texts
                .iter()
                .map(|(key, segment)| (key.row, segment.text.as_ref(), segment.join)),
        )
    }

    /// Map a window position to the nearest text position among the segments
    /// painted in the current frame. Positions above or below every painted
    /// segment snap to the first or last one, which is what an auto-scrolling
    /// drag past the viewport edge needs.
    pub(in crate::shell) fn resolve(&self, position: Point<Pixels>) -> Option<TextPosition> {
        let mut best: Option<(Candidate, TextPosition)> = None;
        for (key, painted) in self.layouts_at(position) {
            let layout = &painted.layout;
            let bounds = layout.bounds();
            let candidate = Candidate::rank(bounds, position);
            if best.as_ref().is_some_and(|(rank, _)| *rank <= candidate) {
                continue;
            }
            let byte = if layout.len() == 0 {
                0
            } else if painted.cell.is_some_and(|cell| cell.contains(&position)) {
                let mut hit = position;
                hit.y = hit
                    .y
                    .clamp(bounds.top(), (bounds.bottom() - px(0.5)).max(bounds.top()));
                match layout.closest_index_for_position(hit) {
                    Ok(index) | Err(index) => index,
                }
            } else if candidate.vertical == Pixels::ZERO {
                match layout.index_for_position(position) {
                    Ok(index) | Err(index) => index,
                }
            } else if position.y < bounds.top() {
                0
            } else {
                layout.len()
            };
            best = Some((
                candidate,
                TextPosition {
                    row: key.row,
                    segment: key.segment,
                    byte: byte.min(layout.len()),
                },
            ));
        }
        best.map(|(_, position)| position)
    }

    pub(in crate::shell) fn segment_len(&self, key: SegmentKey) -> usize {
        self.texts.get(&key).map_or(0, |segment| segment.text.len())
    }

    /// Slice the two ends at character boundaries before joining the selected fields.
    pub(in crate::shell) fn text_between(&self, start: TextPosition, end: TextPosition) -> String {
        let segments = self.texts.range(start.key()..=end.key());
        join_segments(segments.filter_map(|(key, segment)| {
            let text = segment.text.as_ref();
            let from = if *key == start.key() {
                floor_char_boundary(text, start.byte)
            } else {
                0
            };
            let to = if *key == end.key() {
                floor_char_boundary(text, end.byte)
            } else {
                text.len()
            };
            // A zero-width endpoint in a nonempty segment is outside the selection.
            (from < to || text.is_empty()).then(|| (key.row, &text[from..to], segment.join))
        }))
    }
}

/// The selection a context press leaves behind.
///
/// Pressing inside the selection keeps it, so Copy acts on what the reader
/// highlighted. Pressing anywhere else collapses it, the way a browser treats
/// a right-click outside a selection, which leaves the menu with nothing to
/// copy rather than copying text the pointer is no longer near.
pub(in crate::shell) fn selection_after_context_click(
    current: Option<ConversationSelection>,
    hit: Option<TextPosition>,
) -> Option<ConversationSelection> {
    let current = current.filter(|selection| !selection.is_empty())?;
    current.contains(hit?).then_some(current)
}

/// Join claimed segments of one row exactly as
/// [`SelectionRegistry::text_between`] joins them, so the Select All
/// projection and a pointer selection over the same row agree.
pub(in crate::shell) fn join_row_segments(segments: &[(String, SegmentJoin)]) -> String {
    join_segments(
        segments
            .iter()
            .map(|(text, join)| (0, text.as_str(), *join)),
    )
}

fn join_segments<'a>(segments: impl Iterator<Item = (usize, &'a str, SegmentJoin)>) -> String {
    let mut out = String::new();
    let mut previous_row = None;
    for (row, text, join) in segments {
        // Empty table fields still occupy a column, even at the start of a row.
        if text.is_empty() && !join.is_table() {
            continue;
        }
        match previous_row {
            None => {}
            Some(previous) if previous == row => out.push(join.separator()),
            Some(_) => out.push_str("\n\n"),
        }
        out.push_str(text);
        previous_row = Some(row);
    }
    out
}

/// Ordering key for nearest-segment resolution: vertical distance first, then
/// horizontal, then reading order so ties are deterministic.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
struct Candidate {
    vertical: Pixels,
    horizontal: Pixels,
}

impl Candidate {
    fn rank(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Self {
        let vertical = if position.y < bounds.top() {
            bounds.top() - position.y
        } else if position.y > bounds.bottom() {
            position.y - bounds.bottom()
        } else {
            Pixels::ZERO
        };
        let horizontal = if position.x < bounds.left() {
            bounds.left() - position.x
        } else if position.x > bounds.right() {
            position.x - bounds.right()
        } else {
            Pixels::ZERO
        };
        Self {
            vertical,
            horizontal,
        }
    }
}

pub(in crate::shell) fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// The word around `byte`, for double-click selection. Punctuation and
/// whitespace select the single character under the pointer.
pub(in crate::shell) fn word_range_at(text: &str, byte: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let byte = floor_char_boundary(text, byte.min(text.len().saturating_sub(1)));
    let current = text[byte..].chars().next().unwrap_or(' ');
    if !is_word_char(current) {
        return byte..byte + current.len_utf8();
    }
    let start = text[..byte]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| is_word_char(*ch))
        .last()
        .map_or(byte, |(index, _)| index);
    let end = text[byte..]
        .char_indices()
        .find(|(_, ch)| !is_word_char(*ch))
        .map_or(text.len(), |(index, _)| byte + index);
    start..end
}

impl ChroShell {
    /// Claim a selectable segment for `text` in the row being rendered and
    /// return the byte range the current selection covers in it.
    pub(in crate::shell) fn claim_selectable_text(
        &self,
        tab_id: TabId,
        text: &str,
        join: SegmentJoin,
        layout: TextLayout,
    ) -> Option<Range<usize>> {
        let registry = self.conversation_views.selection_registry(tab_id);
        let key = registry.borrow_mut().claim(text, join, layout)?;
        let selection = self.conversation_views.selection(tab_id)?;
        if matches!(selection, ConversationSelection::All)
            && !self.conversation_views.select_all_message_scope.get()
        {
            return None;
        }
        selection.segment_range(key, text)
    }

    pub(in crate::shell) fn selectable_styled_text(&self, tab_id: TabId, text: &str) -> StyledText {
        self.selectable_joined_text(tab_id, text, SegmentJoin::NewLine)
    }

    /// A segment painted beside the one before it, such as the summary that
    /// follows an activity step's verb. Copy joins the two with a space.
    pub(in crate::shell) fn selectable_styled_text_beside(
        &self,
        tab_id: TabId,
        text: &str,
    ) -> StyledText {
        self.selectable_joined_text(tab_id, text, SegmentJoin::SameLine)
    }

    fn selectable_joined_text(&self, tab_id: TabId, text: &str, join: SegmentJoin) -> StyledText {
        let styled = StyledText::new(SharedString::from(text.to_string()));
        let selected = self.claim_selectable_text(tab_id, text, join, styled.layout().clone());
        styled.with_highlights(self.text_highlights_with_find(tab_id, text, Vec::new(), selected))
    }

    /// The same claim for text that already carries highlighting of its own,
    /// such as a shell command coloured by token.
    pub(in crate::shell) fn selectable_highlighted_text(
        &self,
        tab_id: TabId,
        text: &str,
        runs: Vec<(Range<usize>, HighlightStyle)>,
    ) -> StyledText {
        let styled = StyledText::new(SharedString::from(text.to_string()));
        let selected =
            self.claim_selectable_text(tab_id, text, SegmentJoin::NewLine, styled.layout().clone());
        styled.with_highlights(self.text_highlights_with_find(tab_id, text, runs, selected))
    }

    pub(in crate::shell) fn text_highlights_with_find(
        &self,
        tab_id: TabId,
        text: &str,
        mut runs: Vec<(Range<usize>, HighlightStyle)>,
        selected: Option<Range<usize>>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if let Some(state) = self
            .conversation_views
            .find
            .get(&tab_id)
            .filter(|state| state.open && !state.query.trim().is_empty())
        {
            let registry = self.conversation_views.selection_registry(tab_id);
            let registry = registry.borrow();
            if let Some(cursor) = &registry.cursor {
                let segment = cursor.next_segment.saturating_sub(1);
                let preceding = registry
                    .texts
                    .range(
                        SegmentKey {
                            row: cursor.row,
                            segment: 0,
                        }..SegmentKey {
                            row: cursor.row,
                            segment,
                        },
                    )
                    .map(|(_, segment)| {
                        super::find::text_match_ranges(&segment.text, &state.query).len()
                    })
                    .sum::<usize>();
                let first_in_row = state
                    .matches
                    .iter()
                    .position(|row| *row == cursor.row)
                    .unwrap_or(usize::MAX);
                for (index, range) in super::find::text_match_ranges(text, &state.query)
                    .into_iter()
                    .enumerate()
                {
                    let current =
                        first_in_row.checked_add(preceding + index) == Some(state.active_index);
                    let color = if current {
                        crate::palette::warning()
                    } else {
                        crate::palette::primary_alpha(0.22)
                    };
                    runs = super::presentation::highlights_with_overlay(
                        runs,
                        Some(range),
                        HighlightStyle {
                            background_color: Some(color.into()),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        highlights_with_selection(runs, selected)
    }

    /// Source byte range of a rendered Markdown line covered by the selection,
    /// computed from the keys its text chunks are about to claim.
    pub(in crate::shell) fn markdown_line_selection(
        &self,
        tab_id: TabId,
        content: &str,
        hits: &[LineTextHit],
    ) -> Option<Range<usize>> {
        let selection = self.conversation_views.selection(tab_id)?;
        let registry = self.conversation_views.selection_registry(tab_id);
        let first = registry.borrow().next_key()?;
        if !selection.touches_row(first.row) {
            return None;
        }
        let mut covered: Option<Range<usize>> = None;
        for (offset, hit) in hits.iter().enumerate() {
            let key = SegmentKey {
                row: first.row,
                segment: first.segment + offset,
            };
            let chunk = content.get(hit.byte_range.clone()).unwrap_or_default();
            let Some(selected) = selection.segment_range(key, chunk) else {
                continue;
            };
            let start = hit.byte_range.start + selected.start;
            let end = (hit.byte_range.start + selected.end).min(hit.byte_range.end);
            covered = Some(match covered {
                None => start..end,
                Some(range) => range.start.min(start)..range.end.max(end),
            });
        }
        covered
    }

    pub(in crate::shell) fn begin_text_selection(
        &mut self,
        tab_id: TabId,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let registry = self.conversation_views.selection_registry(tab_id);
        let Some(position) = registry.borrow().resolve(event.position) else {
            self.conversation_views.selection_drag = None;
            if self.conversation_views.selection(tab_id).is_some() {
                self.conversation_views.set_selection(tab_id, None);
                cx.notify();
            }
            return;
        };
        let current = self.conversation_views.selection(tab_id);
        let selection = if event.modifiers.shift {
            match current {
                Some(current @ ConversationSelection::Range { .. }) => current.with_head(position),
                _ => ConversationSelection::collapsed(position),
            }
        } else {
            let key = position.key();
            let registry = registry.borrow();
            match event.click_count {
                2 => {
                    let range = word_range_at(registry.text(key).unwrap_or(""), position.byte);
                    ConversationSelection::Range {
                        anchor: TextPosition {
                            byte: range.start,
                            ..position
                        },
                        head: TextPosition {
                            byte: range.end,
                            ..position
                        },
                    }
                }
                count if count >= 3 => {
                    // Inline images can split one cell into multiple text runs.
                    let layouts = registry.layouts_at(event.position);
                    let (first, last) = match layouts.as_slice() {
                        [(first, painted), .., (last, _)]
                            if painted
                                .cell
                                .is_some_and(|cell| cell.contains(&event.position)) =>
                        {
                            (*first, *last)
                        }
                        _ => (key, key),
                    };
                    ConversationSelection::Range {
                        anchor: TextPosition {
                            byte: 0,
                            segment: first.segment,
                            ..position
                        },
                        head: TextPosition {
                            byte: registry.segment_len(last),
                            segment: last.segment,
                            ..position
                        },
                    }
                }
                _ => ConversationSelection::collapsed(position),
            }
        };
        self.conversation_views.selection_drag =
            (event.click_count <= 1 || event.modifiers.shift).then_some(tab_id);
        self.conversation_views
            .set_selection(tab_id, Some(selection));
        cx.notify();
    }

    pub(in crate::shell) fn extend_text_selection(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.conversation_views.selection_drag else {
            return;
        };
        let registry = self.conversation_views.selection_registry(tab_id);
        let head = registry.borrow().resolve(position);
        if let Some(head) = head {
            self.extend_text_selection_to(head, cx);
        }
    }

    pub(in crate::shell) fn extend_text_selection_to(
        &mut self,
        head: TextPosition,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.conversation_views.selection_drag else {
            return;
        };
        let Some(current) = self.conversation_views.selection(tab_id) else {
            self.conversation_views.selection_drag = None;
            return;
        };
        let next = current.with_head(head);
        if next != current {
            self.conversation_views.set_selection(tab_id, Some(next));
            cx.notify();
        }
    }

    /// Drop the tab's selection, for a press that landed on another surface.
    pub(in crate::shell) fn clear_text_selection(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if self.conversation_views.selection(tab_id).is_none() {
            return;
        }
        self.conversation_views.selection_drag = None;
        self.conversation_views.set_selection(tab_id, None);
        cx.notify();
    }

    /// End a drag. A selection that never left its anchor is a plain click
    /// and leaves nothing behind.
    pub(in crate::shell) fn finish_text_selection(&mut self, cx: &mut Context<Self>) {
        let Some(tab_id) = self.conversation_views.selection_drag.take() else {
            return;
        };
        if self
            .conversation_views
            .selection(tab_id)
            .is_some_and(|selection| selection.is_empty())
        {
            self.conversation_views.set_selection(tab_id, None);
            cx.notify();
        }
    }

    /// Open the transcript's context menu where the pointer pressed.
    pub(in crate::shell) fn open_conversation_context_menu(
        &mut self,
        tab_id: TabId,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hit = self
            .conversation_views
            .selection_registry(tab_id)
            .borrow()
            .resolve(position);
        let kept = selection_after_context_click(self.conversation_views.selection(tab_id), hit);
        self.conversation_views.selection_drag = None;
        self.conversation_views.set_selection(tab_id, kept);
        self.conversation_views.context_menu = Some(ConversationContextMenu {
            tab_id,
            position,
            has_selection: kept.is_some(),
        });
        self.tooltip.clear();
        cx.notify();
    }

    /// Close the menu, reporting whether one was open.
    pub(in crate::shell) fn close_conversation_context_menu(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.conversation_views.context_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(in crate::shell) fn apply_conversation_menu_action(
        &mut self,
        action: ConversationMenuAction,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.conversation_views.context_menu.take() else {
            return;
        };
        match action {
            ConversationMenuAction::Copy => {
                let text = self.conversation_selected_text(menu.tab_id, cx);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            ConversationMenuAction::SelectAll => {
                self.select_all_conversation_text(menu.tab_id, cx);
            }
        }
        cx.notify();
    }

    /// Highlight the whole transcript, reporting whether it had text to take.
    pub(in crate::shell) fn select_all_conversation_text(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.conversation_selectable_text(tab_id, cx).is_empty() {
            return false;
        }
        self.conversation_views
            .set_selection(tab_id, Some(ConversationSelection::All));
        cx.notify();
        true
    }

    /// Clipboard text for the tab's current selection.
    pub(in crate::shell) fn conversation_selected_text(&self, tab_id: TabId, cx: &App) -> String {
        let selected = match self.conversation_views.selection(tab_id) {
            None => String::new(),
            Some(ConversationSelection::All) => self.conversation_selectable_text(tab_id, cx),
            Some(selection) => selection
                .ordered()
                .map_or_else(String::new, |(start, end)| {
                    self.conversation_views
                        .selection_registry(tab_id)
                        .borrow()
                        .text_between(start, end)
                }),
        };
        without_session_mention_logo_room(&selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: usize, segment: usize, byte: usize) -> TextPosition {
        TextPosition { row, segment, byte }
    }

    fn key(row: usize, segment: usize) -> SegmentKey {
        SegmentKey { row, segment }
    }

    #[test]
    fn table_copy_preserves_empty_fields_and_omits_outer_separators() {
        use SegmentJoin::{TableCell, TableRow};
        let cells = [
            ("", TableRow),
            ("@932bmchk", TableCell),
            ("", TableCell),
            ("反映済み設定", TableRow),
            ("", TableCell),
            ("URL", TableCell),
        ];
        let mut registry = SelectionRegistry::default();
        registry.begin_row(0);
        for (text, join) in cells {
            registry.claim(text, join, TextLayout::default());
        }
        let expected = "\t@932bmchk\t\n反映済み設定\t\tURL";
        assert_eq!(registry.all_text(), expected);
        assert_eq!(registry.text_between(at(0, 0, 0), at(0, 5, 3)), expected);
        assert_eq!(
            join_row_segments(&cells.map(|(text, join)| (text.into(), join))),
            expected
        );
        assert_eq!(registry.text_between(at(0, 1, 1), at(0, 1, 4)), "932");
        assert_eq!(registry.text_between(at(0, 3, 0), at(0, 3, 6)), "反映");
    }

    #[gpui::test]
    fn markdown_table_pointer_selection_and_link_click(cx: &mut gpui::TestAppContext) {
        use crate::shell::host::ManualClock;
        use crate::shell::test_host::{open_fixture_project, open_window_with_surfaces};
        use gpui::{point, MouseButton::Left};

        let url = "https://lin.ee/uJnaQjG";
        let wrapped = "A long description that wraps over several lines and keeps the neighbouring cells tall enough for a drag below their text.";
        let content = format!(
            "| ID | Link | Notes |\n| --- | --- | --- |\n| `@932bmchk` | [`{url}`]({url}) | {wrapped} |\n| Next | | Done |"
        );
        // Mount the read-only surface directly. Opening a local .md file
        // normally gives the native editor first refusal.
        struct Preview {
            shell: gpui::Entity<ChroShell>,
            tab: TabId,
            content: String,
        }
        impl Render for Preview {
            fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.shell.update(cx, |shell, cx| {
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .on_mouse_move(cx.listener(|shell, event: &gpui::MouseMoveEvent, _, cx| {
                            shell.extend_text_selection(event.position, cx);
                        }))
                        .on_mouse_up(
                            Left,
                            cx.listener(|shell, _, _, cx| {
                                shell.finish_text_selection(cx);
                            }),
                        )
                        .child(shell.standalone_markdown_surface(
                            self.tab,
                            "table-preview",
                            &self.content,
                            Default::default(),
                            cx,
                        ))
                })
            }
        }
        let (shell, mut cx, _host) = open_window_with_surfaces(Rc::new(ManualClock::new()), cx);
        open_fixture_project(&shell, &mut cx);
        let tab = cx.update(|window, cx| {
            let tab = shell.read(cx).active_surface_tab().unwrap().id;
            window.replace_root(cx, |_, _| Preview {
                shell: shell.clone(),
                tab,
                content,
            });
            window.draw(cx).clear(cx);
            tab
        });
        cx.run_until_parked();
        let registry = cx.update(|_, cx| shell.read(cx).conversation_views.selection_registry(tab));
        let cell = |i| {
            let registry = registry.borrow();
            let painted = &registry.painted[&key(0, i)];
            (painted.cell.unwrap(), painted.layout.clone())
        };
        let (id, code) = cell(3);
        let (link, address) = cell(4);
        let (_, notes) = cell(5);
        assert!(notes.bounds().size.height >= code.bounds().size.height * 2.0);
        assert_eq!(address.bounds().size.height, code.bounds().size.height);
        assert_eq!(
            registry.borrow().resolve(cell(7).0.center()),
            Some(at(0, 7, 0))
        );
        let selected = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                assert_eq!(shell.conversation_views.selection_drag, None);
                assert_eq!(shell.active_surface_tab().unwrap().id, tab);
                shell.conversation_selected_text(tab, cx)
            })
        };
        let drag = |cx: &mut gpui::VisualTestContext, from, to| {
            cx.simulate_mouse_down(from, Left, Default::default());
            cx.simulate_mouse_move(to, Left, Default::default());
            cx.simulate_mouse_up(to, Left, Default::default());
            selected(cx)
        };
        let x = |byte| code.position_for_index(byte).unwrap().x;
        for y in [id.top() + px(3.0), id.bottom() - px(3.0)] {
            assert_eq!(drag(&mut cx, point(x(1), y), point(x(4), y)), "932");
            assert_eq!(
                drag(
                    &mut cx,
                    point(id.right() - px(2.0), y),
                    point(id.left() + px(2.0), y)
                ),
                "@932bmchk"
            );
        }
        for (click_count, expected) in [(2, "932bmchk"), (3, "@932bmchk")] {
            let position = point(x(3), id.bottom() - px(4.0));
            cx.simulate_event(MouseDownEvent {
                position,
                button: Left,
                click_count,
                ..Default::default()
            });
            cx.simulate_mouse_up(position, Left, Default::default());
            assert_eq!(selected(&mut cx), expected);
        }
        let start = point(id.left() + px(3.0), id.top() + px(3.0));
        assert_eq!(
            drag(
                &mut cx,
                start,
                point(link.right() - px(3.0), link.bottom() - px(3.0))
            ),
            format!("@932bmchk\t{url}")
        );
        let end = cell(8).0;
        assert_eq!(
            drag(
                &mut cx,
                start,
                point(end.right() - px(3.0), end.bottom() - px(3.0))
            ),
            format!("@932bmchk\t{url}\t{wrapped}\nNext\t\tDone")
        );
        let on_url = |byte| address.position_for_index(byte).unwrap() + point(px(0.0), px(6.0));
        assert_eq!(drag(&mut cx, on_url(8), on_url(14)), "lin.ee");
        cx.simulate_click(on_url(10), Default::default());
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_ne!(shell.active_surface_tab().unwrap().id, tab);
            assert_eq!(shell.conversation_views.selection_drag, None);
        });
    }

    #[test]
    fn table_cell_hits_follow_the_painted_layer_frame_and_row() {
        use gpui::point;

        let mut registry = SelectionRegistry::default();
        registry.begin_frame();
        let bounds = Bounds::from_corners(point(px(0.0), px(0.0)), point(px(80.0), px(40.0)));
        let frame = registry.frame;
        let painted = |cell| PaintedSegment {
            cell,
            layout: TextLayout::default(),
            frame,
        };
        registry.painted.insert(key(1, 0), painted(None));
        registry.painted.insert(key(2, 0), painted(Some(bounds)));
        registry.painted.insert(key(2, 1), painted(Some(bounds)));
        registry.pinned_painted.insert(key(1, 0), painted(None));
        let hits = |registry: &SelectionRegistry| {
            registry
                .layouts_at(bounds.center())
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        assert_eq!(hits(&registry), [key(2, 0), key(2, 1)]);
        registry.set_sticky_header(1, bounds);
        assert_eq!(hits(&registry), [key(1, 0)]);
        registry.invalidate_rows(2..3);
        assert_eq!(registry.painted_layouts().count(), 1);
        registry.painted.insert(key(2, 0), painted(Some(bounds)));
        registry.begin_frame();
        assert!(hits(&registry).is_empty());
    }

    #[test]
    fn header_probe_keeps_prefix_segment_ordinals_and_copy_text() {
        let registry = Rc::new(RefCell::new(SelectionRegistry::default()));
        registry.borrow_mut().begin_row(0);
        registry
            .borrow_mut()
            .claim("prompt", SegmentJoin::NewLine, TextLayout::default());
        assert!(SelectionRegistry::take_row_probe(&registry).is_some());
        assert_eq!(registry.borrow().next_key(), Some(key(0, 1)));
        registry
            .borrow_mut()
            .claim("origin", SegmentJoin::NewLine, TextLayout::default());
        assert!(SelectionRegistry::end_row(&registry).is_some());
        registry.borrow_mut().begin_row(0);
        registry
            .borrow_mut()
            .claim("prompt", SegmentJoin::NewLine, TextLayout::default());
        SelectionRegistry::end_overlay_row(&registry);
        assert_eq!(registry.borrow().text(key(0, 1)), Some("origin"));
    }

    #[test]
    fn a_row_and_its_pinned_copy_resolve_by_which_one_the_pointer_is_over() {
        let mut registry = SelectionRegistry::default();
        registry.begin_frame();
        let frame = registry.frame;
        let painted = || PaintedSegment {
            cell: None,
            layout: TextLayout::default(),
            frame,
        };
        // The expanded row keeps painting under its two-line pinned copy.
        registry.painted.insert(key(3, 0), painted());
        registry.painted.insert(key(4, 0), painted());
        registry.pinned_painted.insert(key(3, 0), painted());
        registry.set_sticky_header(
            3,
            Bounds::from_corners(
                gpui::point(gpui::px(0.0), gpui::px(0.0)),
                gpui::point(gpui::px(400.0), gpui::px(60.0)),
            ),
        );
        let keys_at = |y: f32| {
            registry
                .layouts_at(gpui::point(gpui::px(50.0), gpui::px(y)))
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        assert_eq!(keys_at(30.0), vec![key(3, 0)]);
        assert_eq!(keys_at(200.0), vec![key(3, 0), key(4, 0)]);
        assert_eq!(registry.painted_layouts().count(), 2);
        registry.invalidate_rows(3..4);
        assert!(registry.pinned_painted.is_empty());
    }

    #[test]
    fn sticky_header_occludes_text_below_it_and_expires_with_the_frame() {
        let mut registry = SelectionRegistry::default();
        registry.set_sticky_header(
            3,
            Bounds::from_corners(
                gpui::point(gpui::px(0.0), gpui::px(20.0)),
                gpui::point(gpui::px(400.0), gpui::px(100.0)),
            ),
        );
        assert_eq!(
            registry.sticky_row_at(gpui::point(gpui::px(50.0), gpui::px(30.0))),
            Some(3)
        );
        assert_eq!(
            registry.sticky_row_at(gpui::point(gpui::px(50.0), gpui::px(110.0))),
            None
        );
        registry.begin_frame();
        assert_eq!(
            registry.sticky_row_at(gpui::point(gpui::px(50.0), gpui::px(30.0))),
            None
        );
    }

    #[test]
    fn segment_range_covers_only_segments_between_the_ordered_ends() {
        let selection = ConversationSelection::Range {
            anchor: at(3, 1, 4),
            head: at(1, 0, 2),
        };
        let text = "0123456789";
        assert_eq!(selection.segment_range(key(0, 5), text), None);
        assert_eq!(selection.segment_range(key(1, 0), text), Some(2..10));
        assert_eq!(selection.segment_range(key(1, 1), text), Some(0..10));
        assert_eq!(selection.segment_range(key(2, 0), text), Some(0..10));
        assert_eq!(selection.segment_range(key(3, 0), text), Some(0..10));
        assert_eq!(selection.segment_range(key(3, 1), text), Some(0..4));
        assert_eq!(selection.segment_range(key(3, 2), text), None);
        assert_eq!(
            ConversationSelection::All.segment_range(key(9, 9), "abc"),
            Some(0..3)
        );
        assert_eq!(
            ConversationSelection::All.segment_range(key(9, 9), ""),
            None
        );
    }

    #[test]
    fn segment_range_never_splits_a_multibyte_character() {
        // Byte offsets resolved against the text a segment ordinal held before
        // the row was rebuilt must still yield a sliceable range.
        let selection = ConversationSelection::Range {
            anchor: at(0, 0, 5),
            head: at(0, 0, 11),
        };
        let text = "高い。カーソル";
        let range = selection.segment_range(key(0, 0), text).unwrap();
        assert_eq!(range, 3..9);
        assert_eq!(&text[range], "い。");

        let past_end = ConversationSelection::Range {
            anchor: at(0, 0, 2),
            head: at(0, 0, 999),
        };
        let range = past_end.segment_range(key(0, 0), text).unwrap();
        assert_eq!(range, 0..text.len());

        let inside_one_character = ConversationSelection::Range {
            anchor: at(0, 0, 4),
            head: at(0, 0, 5),
        };
        assert_eq!(inside_one_character.segment_range(key(0, 0), text), None);
    }

    #[test]
    fn collapsed_selection_is_empty_and_touches_only_its_row() {
        let selection = ConversationSelection::collapsed(at(2, 0, 1));
        assert!(selection.is_empty());
        assert_eq!(selection.segment_range(key(2, 0), "abcde"), None);
        assert!(selection.touches_row(2));
        assert!(!selection.touches_row(1));
        assert!(!selection.with_head(at(2, 0, 3)).is_empty());
    }

    #[test]
    fn text_between_joins_segments_and_rows_like_the_select_all_projection() {
        let mut registry = SelectionRegistry::default();
        registry.begin_row(0);
        registry.claim("hello world", SegmentJoin::NewLine, TextLayout::default());
        registry.claim("second", SegmentJoin::NewLine, TextLayout::default());
        registry.cursor = None;
        registry.begin_row(2);
        registry.claim("third row", SegmentJoin::NewLine, TextLayout::default());
        registry.cursor = None;

        assert_eq!(
            registry.text_between(at(0, 0, 6), at(2, 0, 5)),
            "world\nsecond\n\nthird"
        );
        assert_eq!(registry.text_between(at(0, 1, 0), at(0, 1, 3)), "sec");
        assert_eq!(registry.text_between(at(0, 0, 3), at(0, 0, 3)), "");
        assert_eq!(registry.segment_len(key(2, 0)), 9);
    }

    #[test]
    fn text_between_never_splits_a_multibyte_character() {
        let mut registry = SelectionRegistry::default();
        registry.begin_row(0);
        registry.claim("日本語", SegmentJoin::NewLine, TextLayout::default());
        registry.cursor = None;
        assert_eq!(registry.text_between(at(0, 0, 1), at(0, 0, 7)), "日本");
    }

    #[test]
    fn re_rendering_a_row_with_fewer_segments_drops_the_stale_tail() {
        let registry = Rc::new(RefCell::new(SelectionRegistry::default()));
        registry.borrow_mut().begin_row(1);
        registry
            .borrow_mut()
            .claim("a", SegmentJoin::NewLine, TextLayout::default());
        registry
            .borrow_mut()
            .claim("b", SegmentJoin::NewLine, TextLayout::default());
        assert!(SelectionRegistry::end_row(&registry).is_some());
        registry.borrow_mut().begin_row(1);
        registry
            .borrow_mut()
            .claim("a", SegmentJoin::NewLine, TextLayout::default());
        assert!(SelectionRegistry::end_row(&registry).is_some());
        assert_eq!(registry.borrow().text(key(1, 0)), Some("a"));
        assert_eq!(registry.borrow().text(key(1, 1)), None);

        registry.borrow_mut().invalidate_rows(0..2);
        assert_eq!(registry.borrow().text(key(1, 0)), None);
        assert!(SelectionRegistry::end_row(&registry).is_none());
    }

    #[test]
    fn claims_outside_a_row_are_not_selectable() {
        let mut registry = SelectionRegistry::default();
        assert_eq!(
            registry.claim("orphan", SegmentJoin::NewLine, TextLayout::default()),
            None
        );
    }

    #[test]
    fn segments_painted_beside_each_other_copy_as_one_line() {
        let mut registry = SelectionRegistry::default();
        registry.begin_row(0);
        registry.claim("Ran", SegmentJoin::NewLine, TextLayout::default());
        registry.claim(
            "cargo build -p app",
            SegmentJoin::SameLine,
            TextLayout::default(),
        );
        registry.claim("Read", SegmentJoin::NewLine, TextLayout::default());
        registry.claim("README.md", SegmentJoin::SameLine, TextLayout::default());
        registry.cursor = None;

        assert_eq!(
            registry.text_between(at(0, 0, 0), at(0, 3, 9)),
            "Ran cargo build -p app\nRead README.md"
        );
        // A selection that starts inside the summary still opens its own line.
        assert_eq!(
            registry.text_between(at(0, 1, 6), at(0, 2, 4)),
            "build -p app\nRead"
        );
    }

    #[test]
    fn a_context_click_keeps_only_a_selection_it_lands_inside() {
        let range = ConversationSelection::Range {
            anchor: at(1, 0, 2),
            head: at(3, 1, 4),
        };
        assert_eq!(
            selection_after_context_click(Some(range), Some(at(2, 0, 0))),
            Some(range)
        );
        assert_eq!(
            selection_after_context_click(Some(range), Some(at(1, 0, 2))),
            Some(range),
            "the first selected character is inside the selection"
        );
        assert_eq!(
            selection_after_context_click(Some(range), Some(at(3, 1, 4))),
            Some(range),
            "the last selected character is inside the selection"
        );
        assert_eq!(
            selection_after_context_click(Some(range), Some(at(0, 0, 9))),
            None
        );
        assert_eq!(
            selection_after_context_click(Some(range), Some(at(3, 1, 5))),
            None
        );
    }

    #[test]
    fn a_context_click_with_nothing_to_copy_leaves_no_selection_behind() {
        assert_eq!(selection_after_context_click(None, Some(at(1, 0, 0))), None);
        assert_eq!(
            selection_after_context_click(
                Some(ConversationSelection::collapsed(at(1, 0, 0))),
                Some(at(1, 0, 0))
            ),
            None,
            "a caret is not a selection Copy can act on"
        );
        // Select All covers rows the pointer never resolved against.
        assert_eq!(
            selection_after_context_click(Some(ConversationSelection::All), Some(at(7, 2, 1))),
            Some(ConversationSelection::All)
        );
        assert_eq!(
            selection_after_context_click(Some(ConversationSelection::All), None),
            None,
            "a press that resolves to no painted text clears the selection"
        );
    }

    #[test]
    fn word_range_expands_identifiers_and_isolates_punctuation() {
        assert_eq!(word_range_at("fn hello_world(x)", 5), 3..14);
        assert_eq!(word_range_at("fn hello_world(x)", 14), 14..15);
        assert_eq!(word_range_at("fn hello_world(x)", 0), 0..2);
        assert_eq!(word_range_at("日本語 text", 3), 0..9);
        assert_eq!(word_range_at("", 4), 0..0);
        assert_eq!(word_range_at("end", 3), 0..3);
    }
}
