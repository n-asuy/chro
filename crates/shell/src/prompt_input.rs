//! Native multiline prompt editor.
//!
//! The generic fluid-ui field is deliberately single-line. Chro's pinned
//! prompt editor is a wrapping `contentEditable` surface: plain Enter inserts
//! a newline, secondary+Enter submits, pasted text keeps line breaks, the
//! surface grows from 24px to 192px, and all editing remains IME-aware. This
//! view implements that contract directly on GPUI's platform input handler.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    actions, div, fill, point, px, relative, size, App, AppContext, AvailableSpace, Bounds,
    ClipboardEntry, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, FontWeight, GlobalElementId, Hsla,
    InteractiveElement, IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render, ScrollHandle,
    ShapedLine, SharedString, Size, StatefulInteractiveElement, Style, Styled, TextAlign,
    UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use ui_core::host::Tick;
use unicode_segmentation::UnicodeSegmentation;

use crate::palette as p;
use crate::shell::host::ShellHost;

actions!(
    chro_prompt_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        SelectHome,
        SelectEnd,
        DocumentStart,
        DocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        DeleteWordBackward,
        DeleteWordForward,
        DeleteLineBackward,
        DeleteLineForward,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        PlainEnter,
        InsertNewline,
        Submit,
    ]
);

fn drop_placeholder_visible(empty: bool, hovered: bool, dragging: bool, configured: bool) -> bool {
    empty && hovered && dragging && configured
}

const KEY_CONTEXT: &str = "ChroPromptInput";
const LINE_HEIGHT: f32 = 20.0;
const MIN_HEIGHT: f32 = 24.0;
const MAX_HEIGHT: f32 = 192.0;
/// The focus bar's one line is larger than the composer's, like a search
/// field floating over the screen.
const FOCUS_BAR_TEXT_SIZE: f32 = 17.0;
const FOCUS_BAR_LINE_HEIGHT: f32 = 24.0;

/// The focus bar's quiet secondary tone: its placeholder, pickers and icons.
pub(crate) fn focus_bar_secondary() -> gpui::Rgba {
    p::hex(if p::is_dark() { 0x848892 } else { 0x7b7d82 })
}

/// What the focus bar changes on the composer it borrows, restored when the
/// composer returns to the main window.
struct BeforeFocusBar {
    single_line: bool,
    submit_on_plain_enter: bool,
    max_height: f32,
    placeholder: SharedString,
    text_size: f32,
    line_height: f32,
}
const EDITOR_GUTTER_WIDTH: f32 = 44.0;

fn input_key_context(control_submit: bool) -> &'static str {
    if control_submit {
        "ChroPromptInput ControlSubmit"
    } else {
        KEY_CONTEXT
    }
}

/// A binding on the platform's primary modifier (Command on macOS, Control
/// elsewhere). `KeyBinding::new` takes explicit modifiers only; resolving
/// `secondary-` needs the host OS.
fn secondary_binding<A: gpui::Action>(
    keystrokes: &str,
    action: A,
    context: Option<&str>,
    cx: &App,
) -> KeyBinding {
    let predicate = context.map(|context| {
        Rc::new(gpui::KeyBindingContextPredicate::parse(context).expect("static key context"))
    });
    KeyBinding::load(keystrokes, Box::new(action), predicate, false, None, cx)
        .expect("static keystrokes")
}

pub fn init(cx: &mut App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(
            "ctrl-enter",
            Submit,
            Some("ChroPromptInput && ControlSubmit"),
        ),
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("alt-left", WordLeft, context),
        KeyBinding::new("alt-right", WordRight, context),
        KeyBinding::new("alt-shift-left", SelectWordLeft, context),
        KeyBinding::new("alt-shift-right", SelectWordRight, context),
        KeyBinding::new("alt-backspace", DeleteWordBackward, context),
        KeyBinding::new("alt-delete", DeleteWordForward, context),
        secondary_binding("secondary-left", Home, context, cx),
        secondary_binding("secondary-right", End, context, cx),
        secondary_binding("secondary-shift-left", SelectHome, context, cx),
        secondary_binding("secondary-shift-right", SelectEnd, context, cx),
        secondary_binding("secondary-up", DocumentStart, context, cx),
        secondary_binding("secondary-down", DocumentEnd, context, cx),
        secondary_binding("secondary-shift-up", SelectDocumentStart, context, cx),
        secondary_binding("secondary-shift-down", SelectDocumentEnd, context, cx),
        secondary_binding("secondary-backspace", DeleteLineBackward, context, cx),
        secondary_binding("secondary-delete", DeleteLineForward, context, cx),
        secondary_binding("secondary-a", SelectAll, context, cx),
        secondary_binding("secondary-v", Paste, context, cx),
        secondary_binding("secondary-c", Copy, context, cx),
        secondary_binding("secondary-x", Cut, context, cx),
        secondary_binding("secondary-z", Undo, context, cx),
        secondary_binding("secondary-shift-z", Redo, context, cx),
        secondary_binding("secondary-y", Redo, context, cx),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("enter", PlainEnter, context),
        KeyBinding::new("shift-enter", InsertNewline, context),
        secondary_binding("secondary-enter", Submit, context, cx),
        KeyBinding::new("ctrl-enter", Submit, context),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, context),
    ]);
}

type ChangeHandler = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type PopupKeyHandler = Rc<dyn Fn(&str, &str, &mut Window, &mut App) -> bool + 'static>;
type DocumentChangeHandler =
    Rc<dyn Fn(&str, &[PromptInlineAtom], usize, &mut Window, &mut App) + 'static>;
type BoundaryArrowHandler =
    Rc<dyn Fn(isize, Range<usize>, usize, &mut Window, &mut App) -> bool + 'static>;
type AtomHoverHandler =
    Rc<dyn Fn(Option<PromptInlineAtom>, Option<Bounds<Pixels>>, &mut App) + 'static>;
/// Reads the clipboard, files included, through the host.
type ClipboardReader =
    Rc<dyn Fn() -> ui_core::host::HostFuture<ui_core::host::Clipboard> + 'static>;
/// Takes pasted files as attachments; `false` when it took none of them.
type AttachmentHandler =
    Rc<dyn Fn(Vec<ui_core::host::Blob>, &mut Window, &mut App) -> bool + 'static>;

/// How a field that takes attachments pastes.
#[derive(Clone)]
struct AttachmentPaste {
    read: ClipboardReader,
    attach: AttachmentHandler,
}

/// A non-editable prompt reference painted in the native text flow. Its
/// `text_offset` is measured in UTF-8 bytes of editable text only; the pill's
/// display label never leaks into the platform input buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptInlineAtom {
    pub id: usize,
    pub text_offset: usize,
    pub label: SharedString,
    /// Opaque owner data preserved through native undo/redo.
    pub payload: SharedString,
    pub tooltip: Option<SharedString>,
    pub foreground: Hsla,
    pub background: Hsla,
}

/// A caret boundary in the mixed prompt document. `atom_boundary` is the
/// number of atoms at `text_offset` that precede the caret, so the positions
/// immediately before and after a non-editable pill remain distinct even
/// though they share the same editable-text byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct DocumentPoint {
    text_offset: usize,
    atom_boundary: usize,
}

const HISTORY_LIMIT: usize = 256;
const HISTORY_COALESCE: Duration = Duration::from_millis(750);

#[derive(Clone, Debug, PartialEq, Eq)]
struct EditSnapshot {
    content: SharedString,
    inline_atoms: Vec<PromptInlineAtom>,
    selected_range: Range<usize>,
    selection_start_atom_boundary: usize,
    selection_end_atom_boundary: usize,
    selection_reversed: bool,
    all_selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind {
    Insert,
    Backspace,
    Delete,
    Replace,
    Composition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnterKeyKind {
    Secondary,
    Plain,
    Shift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnterOutcome {
    Ignore,
    Submit,
    Newline,
}

fn enter_outcome(
    disabled: bool,
    composing: bool,
    submit_on_plain_enter: bool,
    single_line: bool,
    key: EnterKeyKind,
) -> EnterOutcome {
    if disabled || composing {
        return EnterOutcome::Ignore;
    }

    match key {
        EnterKeyKind::Secondary => EnterOutcome::Submit,
        EnterKeyKind::Plain if submit_on_plain_enter => EnterOutcome::Submit,
        EnterKeyKind::Plain => EnterOutcome::Newline,
        EnterKeyKind::Shift if single_line => EnterOutcome::Submit,
        EnterKeyKind::Shift => EnterOutcome::Newline,
    }
}

impl EditKind {
    fn coalesces(self) -> bool {
        matches!(
            self,
            Self::Insert | Self::Backspace | Self::Delete | Self::Composition
        )
    }
}

#[derive(Default)]
struct EditHistory {
    undo: Vec<EditSnapshot>,
    redo: Vec<EditSnapshot>,
    last_kind: Option<EditKind>,
    last_edit_at: Option<Tick>,
}

impl EditHistory {
    fn record(&mut self, snapshot: EditSnapshot, kind: EditKind, force_boundary: bool, now: Tick) {
        let coalesces = !force_boundary
            && kind.coalesces()
            && self.last_kind == Some(kind)
            && self.last_edit_at.is_some_and(|last| {
                kind == EditKind::Composition
                    || now.saturating_duration_since(last) <= HISTORY_COALESCE
            });
        if !coalesces {
            self.undo.push(snapshot);
            if self.undo.len() > HISTORY_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_kind = Some(kind);
        self.last_edit_at = Some(now);
    }

    fn break_group(&mut self) {
        self.last_kind = None;
        self.last_edit_at = None;
    }

    fn undo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        let snapshot = self.undo.pop()?;
        self.redo.push(current);
        self.break_group();
        Some(snapshot)
    }

    fn redo(&mut self, current: EditSnapshot) -> Option<EditSnapshot> {
        let snapshot = self.redo.pop()?;
        self.undo.push(current);
        self.break_group();
        Some(snapshot)
    }
}

pub struct PromptInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_start_atom_boundary: usize,
    selection_end_atom_boundary: usize,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<PromptLayout>,
    is_selecting: bool,
    all_selected: bool,
    on_change: Option<ChangeHandler>,
    on_submit: Option<ChangeHandler>,
    on_popup_key: Option<PopupKeyHandler>,
    on_document_change: Option<DocumentChangeHandler>,
    on_boundary_arrow: Option<BoundaryArrowHandler>,
    on_atom_hover: Option<AtomHoverHandler>,
    hovered_atom: Option<usize>,
    drop_placeholder: Option<SharedString>,
    drop_hovered: bool,
    attachment_paste: Option<AttachmentPaste>,
    inline_atoms: Vec<PromptInlineAtom>,
    submit_on_plain_enter: bool,
    submit_on_control_enter: bool,
    single_line: bool,
    before_focus_bar: Option<BeforeFocusBar>,
    disabled: bool,
    masked: bool,
    strip_zero_width_space: bool,
    min_height: f32,
    max_height: f32,
    text_size: f32,
    line_height: f32,
    font_weight: FontWeight,
    show_line_numbers: bool,
    json_editor: bool,
    element_id: SharedString,
    history: EditHistory,
    next_edit: Option<(EditKind, bool)>,
    /// The x position Up/Down aim for, and the caret it was recorded at. A
    /// run of vertical moves keeps the column of the line it started on, as a
    /// text view does; any other caret change makes the record stale.
    vertical_goal: Option<(Pixels, DocumentPoint)>,
    caret: CaretPresentation,
    scroll_handle: ScrollHandle,
}

/// Blink and reveal state for the caret, keyed on where it was last painted.
#[derive(Default)]
struct CaretPresentation {
    painted_at: Option<(DocumentPoint, usize)>,
    shown_since: Option<Tick>,
    reveal_pending: bool,
}

/// How long the caret stays on, then off: the system text caret's rhythm.
const CARET_BLINK_PHASE: Duration = Duration::from_millis(500);

fn caret_window_focused(input_focused: bool, window_active: bool) -> bool {
    input_focused && window_active
}

/// Whether a caret shown `elapsed` ago is visible, and how long until it
/// toggles. The caret starts visible whenever it moves.
fn caret_blink_phase(elapsed: Duration) -> (bool, Duration) {
    let phase = CARET_BLINK_PHASE.as_millis();
    let elapsed = elapsed.as_millis();
    let visible = (elapsed / phase).is_multiple_of(2);
    let until_toggle = phase - elapsed % phase;
    (visible, Duration::from_millis(until_toggle as u64))
}

impl PromptInput {
    pub fn build(cx: &mut App, placeholder: impl Into<SharedString>) -> Entity<Self> {
        let placeholder = placeholder.into();
        cx.new(|cx: &mut Context<Self>| Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: "".into(),
            placeholder,
            selected_range: 0..0,
            selection_start_atom_boundary: 0,
            selection_end_atom_boundary: 0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            is_selecting: false,
            all_selected: false,
            on_change: None,
            on_submit: None,
            on_popup_key: None,
            on_document_change: None,
            on_boundary_arrow: None,
            on_atom_hover: None,
            hovered_atom: None,
            drop_placeholder: None,
            drop_hovered: false,
            attachment_paste: None,
            inline_atoms: Vec::new(),
            submit_on_plain_enter: false,
            submit_on_control_enter: false,
            single_line: false,
            before_focus_bar: None,
            disabled: false,
            masked: false,
            strip_zero_width_space: false,
            min_height: MIN_HEIGHT,
            max_height: MAX_HEIGHT,
            text_size: 14.0,
            line_height: LINE_HEIGHT,
            font_weight: FontWeight::NORMAL,
            show_line_numbers: false,
            json_editor: false,
            element_id: "prompt-input-scroll".into(),
            history: EditHistory::default(),
            next_edit: None,
            vertical_goal: None,
            caret: CaretPresentation::default(),
            scroll_handle: ScrollHandle::new(),
        })
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    /// Whether the document holds neither text nor inline references.
    pub fn is_empty(&self) -> bool {
        self.content.is_empty() && self.inline_atoms.is_empty()
    }

    /// Restarts the caret blink with the caret visible when it moved, reveals a
    /// moved caret, and returns its blink epoch while it can be shown.
    fn present_caret(&mut self, focused: bool, now: Tick) -> Option<Tick> {
        let key = (self.cursor_point(), self.content.len());
        if self.caret.painted_at != Some(key) {
            self.caret.painted_at = Some(key);
            self.caret.shown_since = Some(now);
            self.caret.reveal_pending = true;
        }
        if !focused || !self.document_selection_is_empty() {
            self.caret.shown_since = None;
            return None;
        }
        let shown_since = *self.caret.shown_since.get_or_insert(now);
        Some(shown_since)
    }

    /// Scrolls the field just enough to show `caret` after the caret moved.
    fn reveal_caret(&mut self, caret: Bounds<Pixels>) -> bool {
        if !std::mem::take(&mut self.caret.reveal_pending) {
            return false;
        }
        let viewport = self.scroll_handle.bounds();
        let mut offset = self.scroll_handle.offset();
        if caret.top() < viewport.top() {
            offset.y += viewport.top() - caret.top();
        } else if caret.bottom() > viewport.bottom() {
            offset.y -= caret.bottom() - viewport.bottom();
        } else {
            return false;
        }
        self.scroll_handle.set_offset(offset);
        true
    }

    /// Where the text area was last laid out, in window coordinates.
    #[cfg(test)]
    pub(crate) fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.scroll_handle.bounds()
    }

    /// How far the text area is scrolled.
    #[cfg(test)]
    pub(crate) fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll_handle.offset()
    }

    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// Insert final speech as one undoable edit, preserving inline attachments.
    pub fn insert_dictated(
        &mut self,
        words: &str,
        at_caret: bool,
        cx: &mut Context<Self>,
    ) -> (String, Vec<PromptInlineAtom>, usize) {
        let selection = if at_caret {
            self.selected_range.clone()
        } else {
            self.content.len()..self.content.len()
        };
        let (text, caret) = ui_core::speech_text::insert(&self.content, selection, words);
        self.set_content_with_cursor_as_edit(text, caret, cx);
        (self.content.to_string(), self.inline_atoms.clone(), caret)
    }

    pub fn set_content(&mut self, content: impl Into<SharedString>, cx: &mut Context<Self>) {
        let content = content.into();
        self.content = self.sanitize_content(content.as_ref()).into();
        self.inline_atoms.clear();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_start_atom_boundary = 0;
        self.selection_end_atom_boundary = 0;
        self.selection_reversed = false;
        self.all_selected = false;
        self.marked_range = None;
        self.history = EditHistory::default();
        self.next_edit = None;
        cx.notify();
    }

    /// Apply one semantic completion edit while leaving the caret immediately
    /// after the replaced trigger. This matters when @ or / completion occurs
    /// in the middle of an otherwise unchanged prompt.
    pub fn set_content_with_cursor_as_edit(
        &mut self,
        content: impl Into<SharedString>,
        cursor: usize,
        cx: &mut Context<Self>,
    ) {
        let content = content.into();
        let (content, mut cursor) = self.sanitize_content_with_cursor(content.as_ref(), cursor);
        let content = SharedString::from(content);
        while !content.is_char_boundary(cursor) {
            cursor = cursor.saturating_sub(1);
        }
        if content == self.content {
            self.set_collapsed_point(self.point_after_atoms(cursor));
            self.marked_range = None;
            cx.notify();
            return;
        }
        let snapshot = self.snapshot();
        self.history
            .record(snapshot, EditKind::Replace, true, ShellHost::now(cx));
        let old_content = self.content.to_string();
        let new_content = content.to_string();
        let prefix = common_prefix_bytes(&old_content, &new_content);
        let suffix = common_suffix_bytes(&old_content[prefix..], &new_content[prefix..]);
        self.adjust_inline_atoms_for_replacement(
            prefix..old_content.len().saturating_sub(suffix),
            new_content.len().saturating_sub(prefix + suffix),
        );
        self.content = content;
        self.set_collapsed_point(self.point_after_atoms(cursor));
        self.marked_range = None;
        self.next_edit = None;
        cx.notify();
    }

    /// Select the complete UTF-8 buffer. The single-line session-title field
    /// invokes this after focus, matching the original input.select() behavior.
    pub fn select_all_content(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_start_atom_boundary = 0;
        self.selection_end_atom_boundary = self.atom_count_at(self.content.len());
        self.selection_reversed = false;
        self.all_selected = true;
        self.marked_range = None;
        cx.notify();
    }

    pub fn select_byte_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> bool {
        if range.start > range.end
            || range.end > self.content.len()
            || !self.content.is_char_boundary(range.start)
            || !self.content.is_char_boundary(range.end)
        {
            return false;
        }
        self.selected_range = range;
        if self.selected_range.is_empty() {
            let boundary = self.atom_count_at(self.selected_range.start);
            self.selection_start_atom_boundary = boundary;
            self.selection_end_atom_boundary = boundary;
        } else {
            self.selection_start_atom_boundary = self.atom_count_at(self.selected_range.start);
            self.selection_end_atom_boundary = 0;
        }
        self.selection_reversed = false;
        self.all_selected = false;
        self.marked_range = None;
        cx.notify();
        true
    }

    pub fn set_on_change(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_change = Some(Rc::new(handler));
    }

    pub fn set_on_submit(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_submit = Some(Rc::new(handler));
    }

    pub fn set_inline_atoms(&mut self, mut atoms: Vec<PromptInlineAtom>, cx: &mut Context<Self>) {
        let had_inline_atoms = !self.inline_atoms.is_empty();
        for atom in &mut atoms {
            atom.text_offset = self.clamp_boundary(atom.text_offset);
        }
        atoms.sort_by_key(|atom| atom.text_offset);
        self.inline_atoms = atoms;
        self.selection_start_atom_boundary = self
            .selection_start_atom_boundary
            .min(self.atom_count_at(self.selected_range.start));
        self.selection_end_atom_boundary = self
            .selection_end_atom_boundary
            .min(self.atom_count_at(self.selected_range.end));
        if !had_inline_atoms
            && self.document_selection_is_empty()
            && self.selected_range.end == self.content.len()
        {
            let boundary = self.atom_count_at(self.content.len());
            self.selection_start_atom_boundary = boundary;
            self.selection_end_atom_boundary = boundary;
        }
        cx.notify();
    }

    pub fn set_on_document_change(
        &mut self,
        handler: impl Fn(&str, &[PromptInlineAtom], usize, &mut Window, &mut App) + 'static,
    ) {
        self.on_document_change = Some(Rc::new(handler));
    }

    /// Take pasted files as attachments. Paste reads the clipboard through
    /// `read`; when it holds files (copied files or an image) they go to
    /// `attach` and no text is inserted, as the composer of the reference
    /// does with pasted files. When `attach` takes none of them, or the
    /// clipboard holds no files, its text is pasted. A field without
    /// attachments pastes only the clipboard's text.
    pub fn set_attachment_paste(
        &mut self,
        read: impl Fn() -> ui_core::host::HostFuture<ui_core::host::Clipboard> + 'static,
        attach: impl Fn(Vec<ui_core::host::Blob>, &mut Window, &mut App) -> bool + 'static,
    ) {
        self.attachment_paste = Some(AttachmentPaste {
            read: Rc::new(read),
            attach: Rc::new(attach),
        });
    }

    /// The composer keeps plain Enter as a newline. Single-select approval
    /// "Other" fields use the chat-style inverse: Enter submits and
    /// Shift+Enter inserts a newline.
    pub fn set_submit_on_plain_enter(&mut self, enabled: bool) {
        self.submit_on_plain_enter = enabled;
    }

    pub(crate) fn set_focus_bar(
        &mut self,
        active: bool,
        hint: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.scroll_handle.set_offset(gpui::point(px(0.), px(0.)));
        self.caret.reveal_pending = true;
        if active {
            if self.before_focus_bar.is_none() {
                self.before_focus_bar = Some(BeforeFocusBar {
                    single_line: self.single_line,
                    submit_on_plain_enter: self.submit_on_plain_enter,
                    max_height: self.max_height,
                    placeholder: self.placeholder.clone(),
                    text_size: self.text_size,
                    line_height: self.line_height,
                });
            }
            self.set_single_line(true);
            self.text_size = FOCUS_BAR_TEXT_SIZE;
            self.line_height = FOCUS_BAR_LINE_HEIGHT;
            self.set_max_height(FOCUS_BAR_LINE_HEIGHT, cx);
            self.set_placeholder(hint, cx);
        } else if let Some(before) = self.before_focus_bar.take() {
            self.set_single_line(before.single_line);
            self.set_submit_on_plain_enter(before.submit_on_plain_enter);
            self.text_size = before.text_size;
            self.line_height = before.line_height;
            self.set_max_height(before.max_height, cx);
            self.set_placeholder(before.placeholder, cx);
        }
        cx.notify();
    }

    /// Both Enter and Shift+Enter submit without inserting a newline.
    pub fn set_single_line(&mut self, enabled: bool) {
        self.single_line = enabled;
        if enabled {
            self.submit_on_plain_enter = true;
        }
    }

    pub fn set_on_boundary_arrow(
        &mut self,
        handler: impl Fn(isize, Range<usize>, usize, &mut Window, &mut App) -> bool + 'static,
    ) {
        self.on_boundary_arrow = Some(Rc::new(handler));
    }

    pub fn set_on_atom_hover(
        &mut self,
        handler: impl Fn(Option<PromptInlineAtom>, Option<Bounds<Pixels>>, &mut App) + 'static,
    ) {
        self.on_atom_hover = Some(Rc::new(handler));
    }

    pub fn set_drop_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.drop_placeholder = Some(placeholder.into());
    }

    pub fn set_drop_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.drop_hovered != hovered {
            self.drop_hovered = hovered;
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled == disabled {
            return;
        }
        self.disabled = disabled;
        self.is_selecting = false;
        self.marked_range = None;
        cx.notify();
    }

    /// Keep the native input buffer intact while painting an equal-byte mask.
    /// API keys are conventionally ASCII, so this preserves caret geometry and
    /// never places the secret in the shaped-line/render tree.
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        if self.masked != masked {
            self.masked = masked;
            cx.notify();
        }
    }

    /// The original composer parser discards browser caret sentinels around
    /// `contenteditable=false` pills. Keep this opt-in because ordinary text,
    /// question and credential fields are not governed by that parser.
    pub fn set_strip_zero_width_space(&mut self, enabled: bool) {
        self.strip_zero_width_space = enabled;
    }

    pub fn set_max_height(&mut self, max_height: f32, cx: &mut Context<Self>) {
        let next = max_height.max(self.min_height);
        if self.max_height != next {
            self.max_height = next;
            cx.notify();
        }
    }

    pub fn set_min_height(&mut self, min_height: f32, cx: &mut Context<Self>) {
        self.min_height = min_height.max(MIN_HEIGHT);
        self.max_height = self.max_height.max(self.min_height);
        cx.notify();
    }

    /// Switches the shared multiline surface into the file-editor typography
    /// contract. Composer instances keep the compact defaults; code files get
    /// a gutter while prose keeps the uninterrupted document column.
    pub fn set_editor_presentation(
        &mut self,
        show_line_numbers: bool,
        text_size: f32,
        line_height: f32,
        cx: &mut Context<Self>,
    ) {
        if self.show_line_numbers == show_line_numbers
            && self.text_size == text_size.max(8.0)
            && self.line_height == line_height.max(text_size.max(8.0))
        {
            return;
        }
        self.show_line_numbers = show_line_numbers;
        self.text_size = text_size.max(8.0);
        self.line_height = line_height.max(self.text_size);
        cx.notify();
    }

    pub fn set_json_editor(&mut self, cx: &mut Context<Self>) {
        self.json_editor = true;
        self.show_line_numbers = true;
        self.min_height = 560.0;
        self.max_height = 560.0;
        cx.notify();
    }

    pub fn set_font_weight(&mut self, weight: FontWeight, cx: &mut Context<Self>) {
        self.font_weight = weight;
        cx.notify();
    }

    pub fn set_element_id(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.element_id = id.into();
        cx.notify();
    }

    /// Gives an open suggestion popover first refusal on editor-bound keys.
    ///
    /// GPUI dispatches these actions before a parent `on_key_down` listener,
    /// so the bridge lives on the input itself to preserve the original
    /// popover-first keyboard semantics.
    pub fn set_on_popup_key(
        &mut self,
        handler: impl Fn(&str, &str, &mut Window, &mut App) -> bool + 'static,
    ) {
        self.on_popup_key = Some(Rc::new(handler));
    }

    /// Enable the cross-platform feedback shortcut alongside the platform modifier.
    pub fn set_submit_on_control_enter(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.submit_on_control_enter = enabled;
        cx.notify();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Approval keyboard navigation only leaves the multiline Other field
    /// when its caret has reached the corresponding document boundary.
    pub fn caret_at_start(&self) -> bool {
        self.selected_range.start == 0
    }

    pub fn caret_at_end(&self) -> bool {
        self.selected_range.end == self.content.len()
    }

    pub fn selected_byte_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Move the native caret to the text position under a drag/drop point.
    /// The pinned contenteditable does this before inserting a dragged session
    /// reference, and falls back to the end until the first layout exists.
    pub fn set_cursor_from_point(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.break_history_group();
        let point = self
            .last_layout
            .as_ref()
            .and_then(|layout| layout.document_point_for_position(position))
            .unwrap_or_else(|| self.point_after_atoms(self.content.len()));
        self.move_to_point(point, cx);
    }

    fn notify_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.content.to_string();
        if let Some(handler) = self.on_change.clone() {
            handler(&content, window, cx);
        }
        if let Some(handler) = self.on_document_change.clone() {
            handler(
                &content,
                &self.inline_atoms,
                self.cursor_offset(),
                window,
                cx,
            );
        }
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            inline_atoms: self.inline_atoms.clone(),
            selected_range: self.selected_range.clone(),
            selection_start_atom_boundary: self.selection_start_atom_boundary,
            selection_end_atom_boundary: self.selection_end_atom_boundary,
            selection_reversed: self.selection_reversed,
            all_selected: self.all_selected,
        }
    }

    fn restore_snapshot(
        &mut self,
        snapshot: EditSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.content = snapshot.content;
        self.inline_atoms = snapshot.inline_atoms;
        self.selected_range = snapshot.selected_range;
        self.selection_start_atom_boundary = snapshot.selection_start_atom_boundary;
        self.selection_end_atom_boundary = snapshot.selection_end_atom_boundary;
        self.selection_reversed = snapshot.selection_reversed;
        self.all_selected = snapshot.all_selected;
        self.marked_range = None;
        self.next_edit = None;
        cx.notify();
        self.notify_change(window, cx);
    }

    fn prepare_edit(&mut self, kind: EditKind, force_boundary: bool) {
        self.next_edit = Some((kind, force_boundary));
    }

    fn break_history_group(&mut self) {
        self.history.break_group();
    }

    fn handle_popup_key(
        &self,
        key: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.on_popup_key
            .clone()
            .is_some_and(|handler| handler(key, &self.content, window, cx))
    }

    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if enter_outcome(
            self.disabled,
            self.marked_range.is_some(),
            self.submit_on_plain_enter,
            self.single_line,
            EnterKeyKind::Secondary,
        ) == EnterOutcome::Submit
        {
            // The pinned editor delegates every key to an open popover before
            // applying Cmd/Ctrl+Enter submission. This keeps the modifier
            // shortcut usable for selecting the active suggestion as well.
            if self.handle_popup_key("enter", window, cx) {
                return;
            }
            self.invoke_submit(window, cx);
        }
    }

    fn plain_enter(&mut self, _: &PlainEnter, window: &mut Window, cx: &mut Context<Self>) {
        let outcome = enter_outcome(
            self.disabled,
            self.marked_range.is_some(),
            self.submit_on_plain_enter,
            self.single_line,
            EnterKeyKind::Plain,
        );
        if outcome == EnterOutcome::Ignore {
            return;
        }
        if self.handle_popup_key("enter", window, cx) {
            return;
        }
        match outcome {
            EnterOutcome::Submit => self.invoke_submit(window, cx),
            EnterOutcome::Newline => self.insert_newline_text(window, cx),
            EnterOutcome::Ignore => {}
        }
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        let outcome = enter_outcome(
            self.disabled,
            self.marked_range.is_some(),
            self.submit_on_plain_enter,
            self.single_line,
            EnterKeyKind::Shift,
        );
        if outcome == EnterOutcome::Ignore {
            return;
        }
        if self.handle_popup_key("enter", window, cx) {
            return;
        }
        match outcome {
            EnterOutcome::Submit => self.invoke_submit(window, cx),
            EnterOutcome::Newline => self.insert_newline_text(window, cx),
            EnterOutcome::Ignore => {}
        }
    }

    fn invoke_submit(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handler) = self.on_submit.clone() {
            let content = self.content.to_string();
            handler(&content, window, cx);
        }
    }

    fn insert_newline_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_edit(EditKind::Replace, true);
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        if self.document_selection_is_empty() {
            self.move_to_point(self.previous_document_point(self.cursor_point()), cx);
        } else {
            self.move_to_point(self.selection_start_point(), cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        if self.document_selection_is_empty() {
            self.move_to_point(self.next_document_point(self.cursor_point()), cx);
        } else {
            self.move_to_point(self.selection_end_point(), cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_boundary_arrow.clone().is_some_and(|handler| {
            handler(
                -1,
                self.selected_range.clone(),
                self.content.len(),
                window,
                cx,
            )
        }) {
            return;
        }
        if self.handle_popup_key("up", window, cx) {
            return;
        }
        self.move_vertically(-1, false, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_boundary_arrow.clone().is_some_and(|handler| {
            handler(
                1,
                self.selected_range.clone(),
                self.content.len(),
                window,
                cx,
            )
        }) {
            return;
        }
        if self.handle_popup_key("down", window, cx) {
            return;
        }
        self.move_vertically(1, false, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.select_to_point(self.previous_document_point(self.cursor_point()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.select_to_point(self.next_document_point(self.cursor_point()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(-1, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(1, true, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        if self.document_selection_is_empty() {
            self.move_to_point(self.previous_word_point(self.cursor_point()), cx);
        } else {
            self.move_to_point(self.selection_start_point(), cx);
        }
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        if self.document_selection_is_empty() {
            self.move_to_point(self.next_word_point(self.cursor_point()), cx);
        } else {
            self.move_to_point(self.selection_end_point(), cx);
        }
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.select_to_point(self.previous_word_point(self.cursor_point()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.select_to_point(self.next_word_point(self.cursor_point()), cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        let point = self.horizontal_start_point();
        self.select_to_point(point, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        let point = self.horizontal_end_point();
        self.select_to_point(point, cx);
    }

    fn document_start(&mut self, _: &DocumentStart, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.move_to_point(self.point_before_atoms(0), cx);
    }

    fn document_end(&mut self, _: &DocumentEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.move_to_point(self.point_after_atoms(self.content.len()), cx);
    }

    fn select_document_start(
        &mut self,
        _: &SelectDocumentStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.break_history_group();
        self.select_to_point(self.point_before_atoms(0), cx);
    }

    fn select_document_end(
        &mut self,
        _: &SelectDocumentEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.break_history_group();
        self.select_to_point(self.point_after_atoms(self.content.len()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_empty() {
            // Nothing to select here: let the workspace select the transcript,
            // as the reference does for an empty composer.
            cx.propagate();
            return;
        }
        self.break_history_group();
        self.selected_range = 0..self.content.len();
        self.selection_start_atom_boundary = 0;
        self.selection_end_atom_boundary = self.atom_count_at(self.content.len());
        self.selection_reversed = false;
        self.all_selected = true;
        cx.notify();
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.move_to_point(self.horizontal_start_point(), cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.break_history_group();
        self.move_to_point(self.horizontal_end_point(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if !self.all_selected && self.document_selection_is_empty() {
            let cursor = self.cursor_point();
            if let Some(atom_index) = self.atom_index_before(cursor) {
                let snapshot = self.snapshot();
                self.history
                    .record(snapshot, EditKind::Backspace, true, ShellHost::now(cx));
                self.inline_atoms.remove(atom_index);
                self.set_collapsed_point(DocumentPoint {
                    atom_boundary: cursor.atom_boundary.saturating_sub(1),
                    ..cursor
                });
                cx.notify();
                self.notify_change(window, cx);
                return;
            }
            self.select_to_point(self.previous_document_point(cursor), cx);
        }
        self.prepare_edit(EditKind::Backspace, false);
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if !self.all_selected && self.document_selection_is_empty() {
            let cursor = self.cursor_point();
            if let Some(atom_index) = self.atom_index_after(cursor) {
                let snapshot = self.snapshot();
                self.history
                    .record(snapshot, EditKind::Delete, true, ShellHost::now(cx));
                self.inline_atoms.remove(atom_index);
                self.set_collapsed_point(cursor);
                cx.notify();
                self.notify_change(window, cx);
                return;
            }
            self.select_to_point(self.next_document_point(cursor), cx);
        }
        self.prepare_edit(EditKind::Delete, false);
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_to_document_point(
            self.previous_word_point(self.cursor_point()),
            EditKind::Backspace,
            window,
            cx,
        );
    }

    fn delete_word_forward(
        &mut self,
        _: &DeleteWordForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_to_document_point(
            self.next_word_point(self.cursor_point()),
            EditKind::Delete,
            window,
            cx,
        );
    }

    fn delete_line_backward(
        &mut self,
        _: &DeleteLineBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.horizontal_start_point();
        self.delete_to_document_point(target, EditKind::Backspace, window, cx);
    }

    fn delete_line_forward(
        &mut self,
        _: &DeleteLineForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.horizontal_end_point();
        self.delete_to_document_point(target, EditKind::Delete, window, cx);
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if let Some(paste) = self.attachment_paste.clone() {
            let read = (paste.read)();
            cx.spawn_in(window, async move |input, cx| {
                let clipboard = match read.await {
                    Ok(clipboard) => clipboard,
                    Err(error) => {
                        tracing::warn!(%error, "the clipboard could not be read");
                        return;
                    }
                };
                let _ = input.update_in(cx, |input, window, cx| {
                    let text = match clipboard_paste(clipboard) {
                        Some(PasteContent::Files(files, text)) => {
                            if (paste.attach)(files, window, cx) {
                                return;
                            }
                            text
                        }
                        Some(PasteContent::Text(text)) => Some(text),
                        None => None,
                    };
                    if let Some(text) = text {
                        input.insert_pasted_text(&text, window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = paste_text(item.entries()) {
            self.insert_pasted_text(&text, window, cx);
        }
    }

    fn insert_pasted_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.prepare_edit(EditKind::Replace, true);
        self.replace_text_in_range(None, text, window, cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !exports_selection(self.masked, self.has_selection()) {
            // Nothing here to copy: a selection elsewhere, such as the
            // transcript's, takes the command.
            cx.propagate();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.copyable_selected_text()));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || !exports_selection(self.masked, self.has_selection()) {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.copyable_selected_text()));
        self.prepare_edit(EditKind::Replace, true);
        self.replace_text_in_range(None, "", window, cx);
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.marked_range.is_some() {
            return;
        }
        let current = self.snapshot();
        if let Some(snapshot) = self.history.undo(current) {
            self.restore_snapshot(snapshot, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.marked_range.is_some() {
            return;
        }
        let current = self.snapshot();
        if let Some(snapshot) = self.history.redo(current) {
            self.restore_snapshot(snapshot, window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.break_history_group();
        self.focus_handle.focus(window, cx);
        self.is_selecting = event.click_count == 1;
        let point = self.document_point_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to_point(point, cx);
        } else if event.click_count >= 3 {
            let range = paragraph_range_at(&self.content, point.text_offset);
            self.set_selection_points(
                self.point_after_atoms(range.start),
                self.point_before_atoms(range.end),
            );
            cx.notify();
        } else if event.click_count == 2 {
            if let Some((start, end)) = self
                .last_layout
                .as_ref()
                .and_then(|layout| layout.atom_range_for_position(event.position))
            {
                self.set_selection_points(start, end);
            } else {
                let range = word_range_at(&self.content, point.text_offset);
                self.set_selection_points(
                    self.point_after_atoms(range.start),
                    self.point_before_atoms(range.end),
                );
            }
            cx.notify();
        } else {
            self.move_to_point(point, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to_point(self.document_point_for_mouse_position(event.position), cx);
        } else if event.pressed_button.is_none() {
            let hit = self
                .last_layout
                .as_ref()
                .and_then(|layout| layout.atom_at_position(event.position));
            let next = hit.map(|(index, _)| index);
            self.hovered_atom = next;
            if let Some(handler) = &self.on_atom_hover {
                handler(
                    next.and_then(|index| self.inline_atoms.get(index).cloned()),
                    hit.map(|(_, bounds)| bounds),
                    cx,
                );
            }
        }
    }

    fn atom_hover_leave(&mut self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>) {
        if !hovered && self.hovered_atom.take().is_some() {
            if let Some(handler) = &self.on_atom_hover {
                handler(None, None, cx);
            }
        }
    }

    fn move_to_point(&mut self, point: DocumentPoint, cx: &mut Context<Self>) {
        self.set_collapsed_point(self.clamp_document_point(point));
        cx.notify();
    }

    fn select_to_point(&mut self, point: DocumentPoint, cx: &mut Context<Self>) {
        let point = self.clamp_document_point(point);
        let anchor = self.selection_anchor_point();
        self.set_selection_points(anchor, point);
        cx.notify();
    }

    fn set_selection_points(&mut self, anchor: DocumentPoint, point: DocumentPoint) {
        let anchor = self.clamp_document_point(anchor);
        let point = self.clamp_document_point(point);
        self.all_selected = false;
        if anchor <= point {
            self.selected_range = anchor.text_offset..point.text_offset;
            self.selection_start_atom_boundary = anchor.atom_boundary;
            self.selection_end_atom_boundary = point.atom_boundary;
            self.selection_reversed = false;
        } else {
            self.selected_range = point.text_offset..anchor.text_offset;
            self.selection_start_atom_boundary = point.atom_boundary;
            self.selection_end_atom_boundary = anchor.atom_boundary;
            self.selection_reversed = true;
        }
    }

    fn cursor_offset(&self) -> usize {
        self.cursor_point().text_offset
    }

    fn document_point_for_mouse_position(&self, position: Point<Pixels>) -> DocumentPoint {
        self.last_layout
            .as_ref()
            .and_then(|layout| layout.document_point_for_position(position))
            .unwrap_or_else(|| self.point_before_atoms(0))
    }

    /// The caret position one line up or down, aiming for the column the
    /// current run of vertical moves started from, and that column.
    fn vertical_point(&self, direction: i32) -> Option<(DocumentPoint, Pixels)> {
        let layout = self.last_layout.as_ref()?;
        let caret = self.cursor_point();
        let cursor = layout.position_for_document_point(caret)?;
        let goal_x = self
            .vertical_goal
            .filter(|(_, recorded_at)| *recorded_at == caret)
            .map_or(cursor.x, |(x, _)| x);
        // Aim at the middle of the neighbouring row so float error at row
        // edges can never resolve to the current or a skipped row.
        let line_height = layout.line_height();
        let target = point(goal_x, cursor.y + line_height * (direction as f32 + 0.5));
        Some((layout.document_point_for_position(target)?, goal_x))
    }

    fn move_vertically(&mut self, direction: i32, extend: bool, cx: &mut Context<Self>) {
        self.break_history_group();
        let (point, goal_x) = match self.vertical_point(direction) {
            Some((point, goal_x)) => (point, Some(goal_x)),
            None if direction < 0 => (self.point_before_atoms(0), None),
            None => (self.point_after_atoms(self.content.len()), None),
        };
        if extend {
            self.select_to_point(point, cx);
        } else {
            self.move_to_point(point, cx);
        }
        self.vertical_goal = goal_x.map(|x| (x, self.cursor_point()));
    }

    fn horizontal_edge_point(&self, end: bool) -> Option<DocumentPoint> {
        let layout = self.last_layout.as_ref()?;
        let cursor = layout.position_for_document_point(self.cursor_point())?;
        let bounds = layout.bounds()?;
        layout.document_point_for_position(point(
            if end { bounds.right() } else { bounds.left() },
            cursor.y + px(1.0),
        ))
    }

    fn horizontal_start_point(&self) -> DocumentPoint {
        self.horizontal_edge_point(false).unwrap_or_else(|| {
            self.content[..self.cursor_offset()]
                .rfind('\n')
                .map_or_else(
                    || self.point_before_atoms(0),
                    |index| self.point_before_atoms(index + 1),
                )
        })
    }

    fn horizontal_end_point(&self) -> DocumentPoint {
        self.horizontal_edge_point(true).unwrap_or_else(|| {
            let offset = self.content[self.cursor_offset()..]
                .find('\n')
                .map_or(self.content.len(), |index| self.cursor_offset() + index);
            self.point_after_atoms(offset)
        })
    }

    fn clamp_boundary(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.content.len());
        while offset > 0 && !self.content.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn sanitize_content(&self, content: &str) -> String {
        if self.strip_zero_width_space {
            content.replace('\u{200b}', "")
        } else {
            content.to_string()
        }
    }

    fn sanitize_content_with_cursor(&self, content: &str, cursor: usize) -> (String, usize) {
        let mut cursor = cursor.min(content.len());
        while cursor > 0 && !content.is_char_boundary(cursor) {
            cursor -= 1;
        }
        if !self.strip_zero_width_space || !content.contains('\u{200b}') {
            return (content.to_string(), cursor);
        }
        strip_zero_width_space_with_cursor(content, cursor)
    }

    fn adjust_inline_atoms_for_replacement(&mut self, range: Range<usize>, replacement_len: usize) {
        update_inline_atom_offsets(&mut self.inline_atoms, range, replacement_len, false);
    }

    fn copyable_document_text(&self) -> String {
        build_prompt_logical_text(&self.content, &self.inline_atoms)
    }

    fn atom_count_at(&self, offset: usize) -> usize {
        self.inline_atoms
            .iter()
            .filter(|atom| atom.text_offset == offset)
            .count()
    }

    fn point_before_atoms(&self, text_offset: usize) -> DocumentPoint {
        DocumentPoint {
            text_offset: self.clamp_boundary(text_offset),
            atom_boundary: 0,
        }
    }

    fn point_after_atoms(&self, text_offset: usize) -> DocumentPoint {
        let text_offset = self.clamp_boundary(text_offset);
        DocumentPoint {
            text_offset,
            atom_boundary: self.atom_count_at(text_offset),
        }
    }

    fn clamp_document_point(&self, point: DocumentPoint) -> DocumentPoint {
        let text_offset = self.clamp_boundary(point.text_offset);
        DocumentPoint {
            text_offset,
            atom_boundary: point.atom_boundary.min(self.atom_count_at(text_offset)),
        }
    }

    fn set_collapsed_point(&mut self, point: DocumentPoint) {
        let point = self.clamp_document_point(point);
        self.selected_range = point.text_offset..point.text_offset;
        self.selection_start_atom_boundary = point.atom_boundary;
        self.selection_end_atom_boundary = point.atom_boundary;
        self.selection_reversed = false;
        self.all_selected = false;
    }

    fn selection_start_point(&self) -> DocumentPoint {
        DocumentPoint {
            text_offset: self.selected_range.start,
            atom_boundary: self.selection_start_atom_boundary,
        }
    }

    fn selection_end_point(&self) -> DocumentPoint {
        DocumentPoint {
            text_offset: self.selected_range.end,
            atom_boundary: self.selection_end_atom_boundary,
        }
    }

    fn selection_anchor_point(&self) -> DocumentPoint {
        if self.selection_reversed {
            self.selection_end_point()
        } else {
            self.selection_start_point()
        }
    }

    fn cursor_point(&self) -> DocumentPoint {
        if self.selection_reversed {
            self.selection_start_point()
        } else {
            self.selection_end_point()
        }
    }

    /// Whether the field owns a selection that Copy should act on. A caret
    /// with nothing selected does not, which is what lets a selection made
    /// elsewhere on screen reach the clipboard while this field keeps focus.
    pub fn has_selection(&self) -> bool {
        !self.document_selection_is_empty()
    }

    fn document_selection_is_empty(&self) -> bool {
        !self.all_selected && self.selection_start_point() == self.selection_end_point()
    }

    fn previous_document_point(&self, point: DocumentPoint) -> DocumentPoint {
        let point = self.clamp_document_point(point);
        if point.atom_boundary > 0 {
            return DocumentPoint {
                atom_boundary: point.atom_boundary - 1,
                ..point
            };
        }
        if point.text_offset == 0 {
            return point;
        }
        let text_offset = self.previous_boundary(point.text_offset);
        self.point_after_atoms(text_offset)
    }

    fn next_document_point(&self, point: DocumentPoint) -> DocumentPoint {
        let point = self.clamp_document_point(point);
        if point.atom_boundary < self.atom_count_at(point.text_offset) {
            return DocumentPoint {
                atom_boundary: point.atom_boundary + 1,
                ..point
            };
        }
        if point.text_offset == self.content.len() {
            return point;
        }
        let text_offset = self.next_boundary(point.text_offset);
        self.point_before_atoms(text_offset)
    }

    fn previous_word_point(&self, point: DocumentPoint) -> DocumentPoint {
        let point = self.clamp_document_point(point);
        if point.atom_boundary > 0 {
            return DocumentPoint {
                atom_boundary: point.atom_boundary - 1,
                ..point
            };
        }
        self.point_after_atoms(previous_word_boundary(&self.content, point.text_offset))
    }

    fn next_word_point(&self, point: DocumentPoint) -> DocumentPoint {
        let point = self.clamp_document_point(point);
        if point.atom_boundary < self.atom_count_at(point.text_offset) {
            return DocumentPoint {
                atom_boundary: point.atom_boundary + 1,
                ..point
            };
        }
        self.point_before_atoms(next_word_boundary(&self.content, point.text_offset))
    }

    fn delete_to_document_point(
        &mut self,
        target: DocumentPoint,
        kind: EditKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        if self.document_selection_is_empty() {
            let target = self.clamp_document_point(target);
            if target == self.cursor_point() {
                return;
            }
            self.select_to_point(target, cx);
        }
        self.prepare_edit(kind, false);
        self.replace_text_in_range(None, "", window, cx);
    }

    fn atom_index_before(&self, point: DocumentPoint) -> Option<usize> {
        let ordinal = point.atom_boundary.checked_sub(1)?;
        self.inline_atoms
            .iter()
            .enumerate()
            .filter(|(_, atom)| atom.text_offset == point.text_offset)
            .nth(ordinal)
            .map(|(index, _)| index)
    }

    fn atom_index_after(&self, point: DocumentPoint) -> Option<usize> {
        self.inline_atoms
            .iter()
            .enumerate()
            .filter(|(_, atom)| atom.text_offset == point.text_offset)
            .nth(point.atom_boundary)
            .map(|(index, _)| index)
    }

    fn copyable_selected_text(&self) -> String {
        if self.all_selected {
            return self.copyable_document_text();
        }
        build_prompt_logical_range(
            &self.content,
            &self.inline_atoms,
            self.selection_start_point(),
            self.selection_end_point(),
        )
    }
}

/// Whether Copy and Cut may hand a field's selection to the clipboard. A
/// masked field never does, as a password field never does.
fn exports_selection(masked: bool, has_selection: bool) -> bool {
    !masked && has_selection
}

/// What Paste does in a field that takes attachments.
#[derive(Debug, PartialEq)]
enum PasteContent {
    /// The clipboard's files, with its text should they all be refused. The
    /// text beside files, such as their names, is not inserted otherwise.
    Files(Vec<ui_core::host::Blob>, Option<String>),
    Text(String),
}

fn clipboard_paste(clipboard: ui_core::host::Clipboard) -> Option<PasteContent> {
    let text = clipboard.text.map(|text| text.replace("\r\n", "\n"));
    if !clipboard.files.is_empty() {
        return Some(PasteContent::Files(clipboard.files, text));
    }
    text.map(PasteContent::Text)
}

/// The text a field without attachments pastes: the clipboard's strings.
fn paste_text(entries: &[ClipboardEntry]) -> Option<String> {
    let mut strings = entries
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::String(string) => Some(string.text().as_str()),
            // Copied files also carry their names as a string entry, which
            // is what the prompt pastes.
            ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_) => None,
        })
        .peekable();
    strings.peek()?;
    Some(strings.collect::<String>().replace("\r\n", "\n"))
}

fn strip_zero_width_space_with_cursor(content: &str, cursor: usize) -> (String, usize) {
    let cursor = cursor.min(content.len());
    let mut sanitized = String::with_capacity(content.len());
    let mut sanitized_cursor = 0;
    for (index, ch) in content.char_indices() {
        if ch == '\u{200b}' {
            continue;
        }
        sanitized.push(ch);
        if index < cursor {
            sanitized_cursor += ch.len_utf8();
        }
    }
    (sanitized, sanitized_cursor)
}

fn update_inline_atom_offsets(
    atoms: &mut Vec<PromptInlineAtom>,
    range: Range<usize>,
    replacement_len: usize,
    replacing_all: bool,
) {
    let start_boundary = atoms
        .iter()
        .filter(|atom| atom.text_offset == range.start)
        .count();
    let _ = replace_inline_atom_document_range(
        atoms,
        DocumentPoint {
            text_offset: range.start,
            atom_boundary: start_boundary,
        },
        DocumentPoint {
            text_offset: range.end,
            atom_boundary: 0,
        },
        replacement_len,
        replacing_all,
    );
}

/// Apply a replacement to the atom projection and return the atom boundary of
/// the collapsed caret after the inserted text. Atoms wholly covered by the
/// mixed-document range are removed; atoms after it shift with the editable
/// suffix. A collapsed point can therefore insert before, between, or after
/// atoms that share the same raw text offset.
fn replace_inline_atom_document_range(
    atoms: &mut Vec<PromptInlineAtom>,
    start: DocumentPoint,
    end: DocumentPoint,
    replacement_len: usize,
    replacing_all: bool,
) -> usize {
    if replacing_all {
        atoms.clear();
        return 0;
    }

    let next_end = start.text_offset.saturating_add(replacement_len);
    let mut ordinals = std::collections::HashMap::<usize, usize>::new();
    let mut retained = Vec::with_capacity(atoms.len());
    let mut retained_before_cursor = 0;

    for mut atom in atoms.drain(..) {
        let ordinal = ordinals.entry(atom.text_offset).or_default();
        let atom_start = DocumentPoint {
            text_offset: atom.text_offset,
            atom_boundary: *ordinal,
        };
        let atom_end = DocumentPoint {
            atom_boundary: *ordinal + 1,
            ..atom_start
        };
        *ordinal += 1;

        if start <= atom_start && atom_end <= end && start != end {
            continue;
        }

        if atom_end <= start {
            if replacement_len == 0 && atom.text_offset == start.text_offset {
                retained_before_cursor += 1;
            }
        } else if atom_start >= end {
            atom.text_offset = next_end.saturating_add(atom.text_offset - end.text_offset);
        } else {
            // Document boundaries never split an atom, so every atom must be
            // wholly before, selected by, or wholly after a valid range.
            debug_assert!(false, "document range split an inline atom");
            continue;
        }
        retained.push(atom);
    }
    *atoms = retained;
    if replacement_len == 0 {
        retained_before_cursor
    } else {
        0
    }
}

impl PromptInput {
    fn offset_from_utf16(&self, offset: usize) -> usize {
        utf16_offset_to_utf8(&self.content, offset)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.content.len())
    }
}

fn utf16_offset_to_utf8(content: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_count = 0;
    for ch in content.chars() {
        if utf16_count >= offset {
            break;
        }
        utf16_count += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

impl EntityInputHandler for PromptInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let new_text = self.sanitize_content(new_text);
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let (document_start, document_end) =
            if self.marked_range.is_none() && range == self.selected_range {
                (self.selection_start_point(), self.selection_end_point())
            } else if range.is_empty() {
                let point = self.point_after_atoms(range.start);
                (point, point)
            } else {
                (
                    self.point_after_atoms(range.start),
                    self.point_before_atoms(range.end),
                )
            };
        let marked_edit = self.marked_range.is_some();
        let replacing_all = self.all_selected;
        let (kind, force_boundary) = self.next_edit.take().unwrap_or({
            if marked_edit {
                (EditKind::Composition, false)
            } else if !new_text.is_empty() && range.is_empty() {
                (EditKind::Insert, false)
            } else {
                (EditKind::Replace, true)
            }
        });
        let snapshot = self.snapshot();
        self.history
            .record(snapshot, kind, force_boundary, ShellHost::now(cx));
        let cursor_atom_boundary = replace_inline_atom_document_range(
            &mut self.inline_atoms,
            document_start,
            document_end,
            new_text.len(),
            replacing_all,
        );
        let (content, cursor) = if self.json_editor && !marked_edit {
            crate::json_editor::edit(&self.content, range.clone(), &new_text)
        } else {
            (
                format!(
                    "{}{}{}",
                    &self.content[..range.start],
                    new_text,
                    &self.content[range.end..]
                ),
                range.start + new_text.len(),
            )
        };
        self.content = content.into();
        self.selected_range = cursor..cursor;
        self.selection_start_atom_boundary = cursor_atom_boundary;
        self.selection_end_atom_boundary = cursor_atom_boundary;
        self.selection_reversed = false;
        self.all_selected = false;
        self.marked_range = None;
        cx.notify();
        self.notify_change(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let selected_range_in_new_text = new_selected_range_utf16.as_ref().map(|selected| {
            let map = |offset| {
                let raw_offset = utf16_offset_to_utf8(new_text, offset);
                if self.strip_zero_width_space {
                    strip_zero_width_space_with_cursor(new_text, raw_offset).1
                } else {
                    raw_offset
                }
            };
            map(selected.start)..map(selected.end)
        });
        let new_text = self.sanitize_content(new_text);
        let starting_composition = self.marked_range.is_none();
        let replacing_all = self.all_selected;
        let range = range_utf16
            .as_ref()
            .map(|range| self.range_from_utf16(range))
            .or(self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let (document_start, document_end) =
            if self.marked_range.is_none() && range == self.selected_range {
                (self.selection_start_point(), self.selection_end_point())
            } else if range.is_empty() {
                let point = self.point_after_atoms(range.start);
                (point, point)
            } else {
                (
                    self.point_after_atoms(range.start),
                    self.point_before_atoms(range.end),
                )
            };
        let (kind, force_boundary) = self
            .next_edit
            .take()
            .unwrap_or((EditKind::Composition, starting_composition));
        let snapshot = self.snapshot();
        self.history
            .record(snapshot, kind, force_boundary, ShellHost::now(cx));
        let cursor_atom_boundary = replace_inline_atom_document_range(
            &mut self.inline_atoms,
            document_start,
            document_end,
            new_text.len(),
            replacing_all,
        );
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            new_text,
            &self.content[range.end..]
        )
        .into();
        self.marked_range =
            (!new_text.is_empty()).then_some(range.start..range.start + new_text.len());
        self.selected_range = selected_range_in_new_text
            .map(|selected| range.start + selected.start..range.start + selected.end)
            .unwrap_or_else(|| {
                let cursor = range.start + new_text.len();
                cursor..cursor
            });
        if self.selected_range.is_empty() {
            self.selection_start_atom_boundary = cursor_atom_boundary;
            self.selection_end_atom_boundary = cursor_atom_boundary;
        } else {
            self.selection_start_atom_boundary = 0;
            self.selection_end_atom_boundary = self.atom_count_at(self.selected_range.end);
        }
        self.selection_reversed = false;
        self.all_selected = false;
        cx.notify();
        self.notify_change(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.last_layout.as_ref()?;
        let (start, end) = if range == self.selected_range {
            (
                layout.position_for_document_point(self.selection_start_point())?,
                layout.position_for_document_point(self.selection_end_point())?,
            )
        } else if range.is_empty() {
            let position =
                layout.position_for_document_point(self.point_after_atoms(range.start))?;
            (position, position)
        } else {
            (
                layout.position_for_document_point(self.point_after_atoms(range.start))?,
                layout.position_for_document_point(self.point_before_atoms(range.end))?,
            )
        };
        let bounds = layout.bounds()?;
        let line_height = layout.line_height();
        Some(if start.y == end.y {
            Bounds::from_corners(
                start,
                point(end.x.max(start.x + px(1.0)), end.y + line_height),
            )
        } else {
            Bounds::from_corners(
                point(bounds.left(), start.y),
                point(bounds.right(), end.y + line_height),
            )
        })
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.last_layout
            .as_ref()?
            .index_for_position(point)
            .map(|offset| self.offset_to_utf16(offset))
    }
}

#[derive(Clone, Debug)]
struct PromptDisplayAtom {
    content_offset: usize,
    display_range: Range<usize>,
    foreground: Hsla,
    background: Hsla,
}

#[derive(Clone, Debug)]
struct PromptDisplay {
    text: SharedString,
    atoms: Vec<PromptDisplayAtom>,
}

fn masked_prompt_display(content: &str) -> String {
    "*".repeat(content.len())
}

fn build_prompt_display(content: &str, atoms: &[PromptInlineAtom]) -> PromptDisplay {
    let mut display = String::new();
    let mut display_atoms = Vec::with_capacity(atoms.len());
    let mut content_start = 0;
    for atom in atoms {
        let mut anchor = atom.text_offset.min(content.len());
        while anchor > content_start && !content.is_char_boundary(anchor) {
            anchor -= 1;
        }
        display.push_str(&content[content_start..anchor]);
        let display_start = display.len();
        display.push('\u{00a0}');
        display.push_str(&atom.label.replace(' ', "\u{00a0}"));
        display.push('\u{00a0}');
        display_atoms.push(PromptDisplayAtom {
            content_offset: anchor,
            display_range: display_start..display.len(),
            foreground: atom.foreground,
            background: atom.background,
        });
        content_start = anchor;
    }
    display.push_str(&content[content_start..]);
    PromptDisplay {
        text: display.into(),
        atoms: display_atoms,
    }
}

fn build_prompt_logical_text(content: &str, atoms: &[PromptInlineAtom]) -> String {
    let mut output = String::new();
    let mut content_start = 0;
    for atom in atoms {
        let mut anchor = atom.text_offset.min(content.len());
        while anchor > content_start && !content.is_char_boundary(anchor) {
            anchor -= 1;
        }
        output.push_str(&content[content_start..anchor]);
        output.push_str(&atom.label);
        content_start = anchor;
    }
    output.push_str(&content[content_start..]);
    output
}

fn build_prompt_logical_range(
    content: &str,
    atoms: &[PromptInlineAtom],
    start: DocumentPoint,
    end: DocumentPoint,
) -> String {
    if start >= end {
        return String::new();
    }
    let mut output = String::new();
    let mut content_start = start.text_offset.min(content.len());
    let content_end = end.text_offset.min(content.len());
    let mut ordinals = std::collections::HashMap::<usize, usize>::new();

    for atom in atoms {
        let anchor = atom.text_offset.min(content.len());
        let ordinal = ordinals.entry(anchor).or_default();
        let atom_start = DocumentPoint {
            text_offset: anchor,
            atom_boundary: *ordinal,
        };
        let atom_end = DocumentPoint {
            atom_boundary: *ordinal + 1,
            ..atom_start
        };
        *ordinal += 1;

        if atom_end <= start || atom_start >= end {
            continue;
        }
        if content_start < anchor && anchor <= content_end {
            output.push_str(&content[content_start..anchor]);
            content_start = anchor;
        }
        if start <= atom_start && atom_end <= end {
            output.push_str(&atom.label);
        }
    }
    if content_start < content_end {
        output.push_str(&content[content_start..content_end]);
    }
    output
}

fn common_prefix_bytes(left: &str, right: &str) -> usize {
    left.chars()
        .zip(right.chars())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}

fn common_suffix_bytes(left: &str, right: &str) -> usize {
    left.chars()
        .rev()
        .zip(right.chars().rev())
        .take_while(|(left, right)| left == right)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}

fn previous_word_boundary(content: &str, offset: usize) -> usize {
    let offset = offset.min(content.len());
    let segments = content.split_word_bound_indices().collect::<Vec<_>>();
    let Some(mut index) = segments.iter().rposition(|(start, _)| *start < offset) else {
        return 0;
    };
    while segments[index].1.chars().all(char::is_whitespace) {
        let Some(previous) = index.checked_sub(1) else {
            return 0;
        };
        index = previous;
    }
    segments[index].0
}

fn next_word_boundary(content: &str, offset: usize) -> usize {
    let offset = offset.min(content.len());
    let segments = content.split_word_bound_indices().collect::<Vec<_>>();
    let Some(mut index) = segments
        .iter()
        .position(|(start, segment)| offset < start.saturating_add(segment.len()))
    else {
        return content.len();
    };
    while segments[index].1.chars().all(char::is_whitespace) {
        index += 1;
        if index == segments.len() {
            return content.len();
        }
    }
    segments[index].0 + segments[index].1.len()
}

fn word_range_at(content: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(content.len());
    content
        .split_word_bound_indices()
        .find_map(|(start, segment)| {
            let end = start + segment.len();
            (start <= offset && offset < end).then_some(start..end)
        })
        .unwrap_or(offset..offset)
}

fn paragraph_range_at(content: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(content.len());
    let start = content[..offset].rfind('\n').map_or(0, |index| index + 1);
    let end = content[offset..]
        .find('\n')
        .map_or(content.len(), |index| offset + index + 1);
    start..end
}

fn content_to_display_index(
    index: usize,
    content_len: usize,
    atoms: &[PromptDisplayAtom],
) -> usize {
    let index = index.min(content_len);
    index
        + atoms
            .iter()
            .filter(|atom| atom.content_offset <= index)
            .map(|atom| atom.display_range.len())
            .sum::<usize>()
}

fn document_point_to_display_index(point: DocumentPoint, atoms: &[PromptDisplayAtom]) -> usize {
    let inserted_before = atoms
        .iter()
        .filter(|atom| atom.content_offset < point.text_offset)
        .map(|atom| atom.display_range.len())
        .sum::<usize>();
    let inserted_at_boundary = atoms
        .iter()
        .filter(|atom| atom.content_offset == point.text_offset)
        .take(point.atom_boundary)
        .map(|atom| atom.display_range.len())
        .sum::<usize>();
    point.text_offset + inserted_before + inserted_at_boundary
}

#[derive(Clone, Default)]
struct PromptLayout(Rc<RefCell<Option<PromptLayoutData>>>);

struct PromptLayoutData {
    lines: Vec<WrappedLine>,
    bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    content_len: usize,
    display_len: usize,
    atoms: Vec<PromptDisplayAtom>,
}

impl PromptLayout {
    fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.0.borrow().as_ref()?.bounds
    }

    fn line_height(&self) -> Pixels {
        self.0
            .borrow()
            .as_ref()
            .map_or(px(LINE_HEIGHT), |data| data.line_height)
    }

    fn position_for_document_point(&self, point: DocumentPoint) -> Option<Point<Pixels>> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        data.display_position_for_index(data.document_point_to_display(point))
    }

    fn atom_at_position(&self, position: Point<Pixels>) -> Option<(usize, Bounds<Pixels>)> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        data.atoms.iter().enumerate().find_map(|(index, atom)| {
            let start = data.display_position_for_index(atom.display_range.start)?;
            let end = data.display_position_for_index(atom.display_range.end)?;
            let bounds = Bounds::from_corners(start, point(end.x, end.y + data.line_height));
            bounds.contains(&position).then_some((index, bounds))
        })
    }

    fn atom_backgrounds(&self) -> Vec<PaintQuad> {
        let data = self.0.borrow();
        let Some(data) = data.as_ref() else {
            return Vec::new();
        };
        data.atoms
            .iter()
            .filter_map(|atom| {
                let start = data.display_position_for_index(atom.display_range.start)?;
                let end = data.display_position_for_index(atom.display_range.end)?;
                (start.y == end.y).then(|| {
                    fill(
                        Bounds::from_corners(
                            point(start.x, start.y + px(1.0)),
                            point(end.x, end.y + data.line_height - px(1.0)),
                        ),
                        atom.background,
                    )
                    .corner_radii(px(4.0))
                })
            })
            .collect()
    }

    fn all_selection_positions(&self) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        Some((
            data.display_position_for_index(0)?,
            data.display_position_for_index(data.display_len)?,
        ))
    }

    fn index_for_position(&self, position: Point<Pixels>) -> Option<usize> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        data.display_index_for_position(position)
            .map(|index| data.display_to_content(index))
    }

    fn document_point_for_position(&self, position: Point<Pixels>) -> Option<DocumentPoint> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        data.display_index_for_position(position)
            .map(|index| data.display_to_document_point(index))
    }

    fn atom_range_for_position(
        &self,
        position: Point<Pixels>,
    ) -> Option<(DocumentPoint, DocumentPoint)> {
        let data = self.0.borrow();
        let data = data.as_ref()?;
        let index = data.display_index_for_position(position)?;
        data.atom_range_for_display_index(index)
    }
}

impl PromptLayoutData {
    fn display_position_for_index(&self, index: usize) -> Option<Point<Pixels>> {
        let bounds = self.bounds?;
        let index = index.min(self.display_len);
        let mut origin = bounds.origin;
        let mut line_start = 0;
        for line in &self.lines {
            let line_end = line_start + line.len();
            if index <= line_end {
                return line
                    .position_for_index(index.saturating_sub(line_start), self.line_height)
                    .map(|position| origin + position);
            }
            origin.y += line.size(self.line_height).height;
            line_start = line_end + 1;
        }
        (index == self.display_len).then_some(origin)
    }

    fn document_point_to_display(&self, mut point: DocumentPoint) -> usize {
        point.text_offset = point.text_offset.min(self.content_len);
        point.atom_boundary = point.atom_boundary.min(
            self.atoms
                .iter()
                .filter(|atom| atom.content_offset == point.text_offset)
                .count(),
        );
        document_point_to_display_index(point, &self.atoms).min(self.display_len)
    }

    fn display_to_content(&self, index: usize) -> usize {
        let index = index.min(self.display_len);
        let mut inserted = 0;
        for atom in &self.atoms {
            if index < atom.display_range.start {
                break;
            }
            if index < atom.display_range.end {
                return atom.content_offset;
            }
            inserted += atom.display_range.len();
        }
        index.saturating_sub(inserted).min(self.content_len)
    }

    fn display_to_document_point(&self, index: usize) -> DocumentPoint {
        let index = index.min(self.display_len);
        let mut inserted = 0;
        let mut ordinals = std::collections::HashMap::<usize, usize>::new();
        for atom in &self.atoms {
            let ordinal = ordinals.entry(atom.content_offset).or_default();
            if index < atom.display_range.start {
                break;
            }
            if index <= atom.display_range.end {
                let relative = index.saturating_sub(atom.display_range.start);
                let boundary = if relative.saturating_mul(2) < atom.display_range.len() {
                    *ordinal
                } else {
                    *ordinal + 1
                };
                return DocumentPoint {
                    text_offset: atom.content_offset,
                    atom_boundary: boundary,
                };
            }
            inserted += atom.display_range.len();
            *ordinal += 1;
        }
        let text_offset = index.saturating_sub(inserted).min(self.content_len);
        DocumentPoint {
            text_offset,
            atom_boundary: self
                .atoms
                .iter()
                .filter(|atom| {
                    atom.content_offset == text_offset && atom.display_range.end <= index
                })
                .count(),
        }
    }

    fn atom_range_for_display_index(&self, index: usize) -> Option<(DocumentPoint, DocumentPoint)> {
        let mut ordinals = std::collections::HashMap::<usize, usize>::new();
        for atom in &self.atoms {
            let ordinal = ordinals.entry(atom.content_offset).or_default();
            if atom.display_range.contains(&index) {
                let start = DocumentPoint {
                    text_offset: atom.content_offset,
                    atom_boundary: *ordinal,
                };
                return Some((
                    start,
                    DocumentPoint {
                        atom_boundary: *ordinal + 1,
                        ..start
                    },
                ));
            }
            *ordinal += 1;
        }
        None
    }

    fn display_index_for_position(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.bounds?;
        if position.y < bounds.top() {
            return Some(0);
        }
        let mut origin = bounds.origin;
        let mut line_start = 0;
        for line in &self.lines {
            let height = line.size(self.line_height).height;
            // Rows are half-open [top, bottom), matching how a wrapped line
            // picks its row, so a line's bottom edge belongs to the next line.
            if position.y < origin.y + height {
                let local = position - origin;
                let index = line
                    .closest_index_for_position(local, self.line_height)
                    .unwrap_or_else(|index| index);
                return Some((line_start + index).min(self.display_len));
            }
            origin.y += height;
            line_start += line.len() + 1;
        }
        Some(self.display_len)
    }
}

struct PromptTextElement {
    input: Entity<PromptInput>,
}

struct PromptPrepaintState {
    cursor: Option<PaintQuad>,
    atom_backgrounds: Vec<PaintQuad>,
    selection: Vec<PaintQuad>,
    line_numbers: Vec<ShapedLine>,
}

impl Element for PromptTextElement {
    type RequestLayoutState = PromptLayout;
    type PrepaintState = PromptPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let dropping = drop_placeholder_visible(
            content.is_empty() && input.inline_atoms.is_empty(),
            input.drop_hovered,
            cx.has_active_drag(),
            input.drop_placeholder.is_some(),
        );
        let showing_placeholder = dropping || (content.is_empty() && input.inline_atoms.is_empty());
        let display = if showing_placeholder {
            PromptDisplay {
                text: if dropping {
                    input.drop_placeholder.clone().unwrap_or_default()
                } else {
                    input.placeholder.clone()
                },
                atoms: Vec::new(),
            }
        } else if input.masked {
            PromptDisplay {
                text: masked_prompt_display(&content).into(),
                atoms: Vec::new(),
            }
        } else {
            build_prompt_display(&content, &input.inline_atoms)
        };
        let single_line = input.before_focus_bar.is_some();
        // Preserve byte offsets and the original multiline document.
        let display_text = if single_line && display.text.contains(['\n', '\r']) {
            SharedString::from(display.text.replace(['\n', '\r'], " "))
        } else {
            display.text
        };
        let display_atoms = display.atoms;
        let content_color = p::text();
        let placeholder_color = if dropping {
            p::blue()
        } else if single_line {
            focus_bar_secondary()
        } else {
            p::muted()
        };
        let marked_range = (!content.is_empty())
            .then(|| input.marked_range.clone())
            .flatten()
            .map(|range| {
                content_to_display_index(range.start, content.len(), &display_atoms)
                    ..content_to_display_index(range.end, content.len(), &display_atoms)
            });
        let line_height = px(input.line_height);
        let text_size = input.text_size;
        let font_weight = input.font_weight;
        let json_editor = input.json_editor && !showing_placeholder;
        let syntax = if json_editor {
            crate::json_editor::tokens(&display_text)
        } else {
            Vec::new()
        };
        let syntax_error = json_editor
            .then(|| crate::json_editor::error_range(&display_text))
            .flatten();
        let layout = PromptLayout::default();
        let write_layout = layout.clone();
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        // Measurement runs after the parent's style stack has unwound.
        // Capture inherited tracking here, as the ordinary Text element does.
        let inherited_text_style = window.text_style();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _cx| {
                let mut text_style = inherited_text_style.clone();
                let configured_font = p::ui_font();
                text_style.font_family = if json_editor {
                    p::MONO_FONT.into()
                } else {
                    configured_font.family
                };
                text_style.font_features = configured_font.features;
                text_style.font_fallbacks = configured_font.fallbacks;
                text_style.font_weight = font_weight;
                let font_size = px(text_size);
                let wrap_width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let wrap_width = wrap_width.filter(|_| !single_line);
                let mut boundaries = vec![0, display_text.len()];
                for (range, _) in &syntax {
                    boundaries.extend([range.start, range.end]);
                }
                if let Some(range) = &syntax_error {
                    boundaries.extend([range.start, range.end]);
                }
                for atom in &display_atoms {
                    boundaries.push(atom.display_range.start);
                    boundaries.push(atom.display_range.end);
                }
                if let Some(marked) = &marked_range {
                    boundaries.push(marked.start);
                    boundaries.push(marked.end);
                }
                boundaries.sort_unstable();
                boundaries.dedup();
                let runs = boundaries
                    .windows(2)
                    .filter_map(|boundary| {
                        let range = boundary[0]..boundary[1];
                        (!range.is_empty()).then(|| {
                            let mut run = text_style.to_run(range.len());
                            run.color = content_color.into();
                            if let Some((_, token)) = syntax.iter().find(|(token, _)| {
                                token.start <= range.start && range.end <= token.end
                            }) {
                                use crate::json_editor::Token;
                                run.color = gpui::rgb(match (p::is_dark(), token) {
                                    (true, Token::Key) => 0x9cdcfe,
                                    (false, Token::Key) => 0x0451a5,
                                    (true, Token::String) => 0xce9178,
                                    (false, Token::String) => 0xa31515,
                                    (true, Token::Number) => 0xb5cea8,
                                    (false, Token::Number) => 0x098658,
                                    (true, Token::Literal) => 0x569cd6,
                                    (false, Token::Literal) => 0x0000ff,
                                    (_, Token::Punctuation) => {
                                        if p::is_dark() {
                                            0xd4d4d4
                                        } else {
                                            0x444444
                                        }
                                    }
                                })
                                .into();
                            }
                            if syntax_error.as_ref().is_some_and(|error| {
                                error.start <= range.start && range.end <= error.end
                            }) {
                                run.underline = Some(UnderlineStyle {
                                    color: Some(p::error_text().into()),
                                    thickness: px(1.0),
                                    wavy: true,
                                });
                            }
                            if showing_placeholder {
                                run.color = placeholder_color.into();
                            } else if let Some(atom) = display_atoms.iter().find(|atom| {
                                atom.display_range.start <= range.start
                                    && range.end <= atom.display_range.end
                            }) {
                                run.color = atom.foreground;
                            } else if marked_range.as_ref().is_some_and(|marked| {
                                marked.start <= range.start && range.end <= marked.end
                            }) {
                                run.underline = Some(UnderlineStyle {
                                    color: Some(run.color),
                                    thickness: px(1.0),
                                    wavy: false,
                                });
                            }
                            run
                        })
                    })
                    .collect::<Vec<_>>();
                let lines = window
                    .text_system()
                    .shape_text_with_letter_spacing(
                        display_text.clone(),
                        font_size,
                        &runs,
                        wrap_width,
                        None,
                        text_style.letter_spacing.to_pixels(window.rem_size()),
                    )
                    .map(|lines| lines.into_iter().collect::<Vec<_>>())
                    .unwrap_or_default();
                let mut measured = Size::new(Pixels::ZERO, line_height);
                for line in &lines {
                    let line_size = line.size(line_height);
                    measured.width = measured.width.max(line_size.width);
                    measured.height += line_size.height;
                }
                if !lines.is_empty() {
                    measured.height -= line_height;
                }
                if let Some(width) = wrap_width {
                    measured.width = width;
                }
                write_layout.0.borrow_mut().replace(PromptLayoutData {
                    lines,
                    bounds: None,
                    line_height,
                    content_len: content.len(),
                    display_len: display_text.len(),
                    atoms: display_atoms.clone(),
                });
                measured
            });
        (layout_id, layout)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(data) = layout.0.borrow_mut().as_mut() {
            data.bounds = Some(bounds);
        }
        let input = self.input.read(cx);
        let theme = fluid_ui::Theme::of(cx);
        let line_height = layout.line_height();
        // The pill has one fixed-width line. Translate the layout itself so
        // the caret, IME, selection and hit testing share the painted origin.
        if input.before_focus_bar.is_some() {
            if let Some(caret) = layout.position_for_document_point(input.cursor_point()) {
                let mut visible = bounds;
                let overflow = (caret.x + px(3.) - bounds.right()).max(px(0.));
                visible.origin.x -= overflow;
                visible.size.width += overflow;
                if let Some(data) = layout.0.borrow_mut().as_mut() {
                    data.bounds = Some(visible);
                }
            }
        }
        let cursor_position = layout.position_for_document_point(input.cursor_point());
        let cursor = input
            .document_selection_is_empty()
            .then(|| {
                cursor_position.map(|position| {
                    fill(Bounds::new(position, size(px(1.5), line_height)), p::text())
                })
            })
            .flatten();
        let selection = if input.document_selection_is_empty() {
            Vec::new()
        } else {
            selection_quads(
                layout,
                input.selection_start_point(),
                input.selection_end_point(),
                input.all_selected,
                theme.primary,
            )
        };
        let line_numbers = if input.show_line_numbers {
            let font_size = px((input.text_size - 2.0).max(8.0));
            (1..=layout
                .0
                .borrow()
                .as_ref()
                .map_or(0, |data| data.lines.len()))
                .map(|line_number| {
                    let text = SharedString::from(line_number.to_string());
                    let mut run = window.text_style().to_run(text.len());
                    run.color = theme.faint_foreground;
                    window
                        .text_system()
                        .shape_line(text, font_size, &[run], None)
                })
                .collect()
        } else {
            Vec::new()
        };
        PromptPrepaintState {
            cursor,
            atom_backgrounds: layout.atom_backgrounds(),
            selection,
            line_numbers,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let disabled = self.input.read(cx).disabled;
        if !disabled {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.input.clone()),
                cx,
            );
        }
        for quad in state.atom_backgrounds.drain(..) {
            window.paint_quad(quad);
        }
        for quad in state.selection.drain(..) {
            window.paint_quad(quad);
        }
        if let Some(data) = layout.0.borrow().as_ref() {
            let bounds = data.bounds.unwrap_or(bounds);
            let mut origin = bounds.origin;
            for (index, line) in data.lines.iter().enumerate() {
                if let Some(line_number) = state.line_numbers.get(index) {
                    let number_origin =
                        point(bounds.left() - px(10.0) - line_number.width, origin.y);
                    let _ = line_number.paint(
                        number_origin,
                        data.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                let _ = line.paint(
                    origin,
                    data.line_height,
                    TextAlign::Left,
                    Some(bounds),
                    window,
                    cx,
                );
                origin.y += line.size(data.line_height).height;
            }
            if !state.line_numbers.is_empty() {
                let theme = fluid_ui::Theme::of(cx);
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left() - px(1.0), bounds.top()),
                        size(px(1.0), bounds.size.height),
                    ),
                    theme.hairline,
                ));
            }
        }
        let focused = !disabled
            && caret_window_focused(focus_handle.is_focused(window), window.is_window_active());
        let cursor = state.cursor.take();
        let (epoch, revealed) = self.input.update(cx, |input, cx| {
            let epoch = input.present_caret(focused, ShellHost::now(cx));
            let revealed = focused
                && cursor
                    .as_ref()
                    .is_some_and(|cursor| input.reveal_caret(cursor.bounds));
            (epoch, revealed)
        });
        if revealed {
            window.refresh();
        } else if let (Some(epoch), Some(cursor)) = (epoch, cursor) {
            window.paint_retained_cached(
                Rc::new(move |window, cx| {
                    let (visible, until_toggle) =
                        caret_blink_phase(ShellHost::now(cx).saturating_duration_since(epoch));
                    paint_caret_phase(window, &cursor, visible);
                    crate::motion::frame::after(until_toggle, window, cx, false);
                    u64::from(visible)
                }),
                cx,
            );
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(layout.clone());
        });
    }
}

fn paint_caret_phase(window: &mut Window, cursor: &PaintQuad, visible: bool) {
    // Keep the retained paint range constant across the blink. Removing the
    // quad makes every cached sibling rebuild its ranges on the next input.
    let mut cursor = cursor.clone();
    let opacity = if visible { 1.0 } else { 0.0 };
    cursor.background = cursor.background.opacity(opacity);
    cursor.border_color = cursor.border_color.opacity(opacity);
    cursor.border_colors = cursor
        .border_colors
        .map(|colors| colors.map(|color| color.opacity(opacity)));
    window.paint_quad(cursor);
}

fn selection_quads(
    layout: &PromptLayout,
    start_point: DocumentPoint,
    end_point: DocumentPoint,
    all_selected: bool,
    mut color: gpui::Hsla,
) -> Vec<PaintQuad> {
    color.a *= 0.25;
    let Some(bounds) = layout.bounds() else {
        return Vec::new();
    };
    let positions = if all_selected {
        layout.all_selection_positions()
    } else {
        layout
            .position_for_document_point(start_point)
            .zip(layout.position_for_document_point(end_point))
    };
    let Some((start, end)) = positions else {
        return Vec::new();
    };
    let line_height = layout.line_height();
    if start.y == end.y {
        return vec![fill(
            Bounds::from_corners(
                start,
                point(end.x.max(start.x + px(1.0)), start.y + line_height),
            ),
            color,
        )];
    }
    let mut quads = vec![fill(
        Bounds::from_corners(start, point(bounds.right(), start.y + line_height)),
        color,
    )];
    let mut y = start.y + line_height;
    while y < end.y {
        quads.push(fill(
            Bounds::new(
                point(bounds.left(), y),
                size(bounds.size.width, line_height),
            ),
            color,
        ));
        y += line_height;
    }
    quads.push(fill(
        Bounds::from_corners(
            point(bounds.left(), end.y),
            point(end.x.max(bounds.left() + px(1.0)), end.y + line_height),
        ),
        color,
    ));
    quads
}

impl Render for PromptInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.disabled;
        let min_height = self.min_height;
        let max_height = self.max_height;
        let text_size = self.text_size;
        let line_height = self.line_height;
        let font_weight = self.font_weight;
        let show_line_numbers = self.show_line_numbers;
        div()
            .id(self.element_id.clone())
            .key_context(input_key_context(self.submit_on_control_enter))
            .track_focus(&self.focus_handle)
            .cursor(if disabled {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            })
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::document_start))
            .on_action(cx.listener(Self::document_end))
            .on_action(cx.listener(Self::select_document_start))
            .on_action(cx.listener(Self::select_document_end))
            .on_action(cx.listener(Self::delete_word_backward))
            .on_action(cx.listener(Self::delete_word_forward))
            .on_action(cx.listener(Self::delete_line_backward))
            .on_action(cx.listener(Self::delete_line_forward))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::plain_enter))
            .on_action(cx.listener(Self::insert_newline))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_hover(cx.listener(Self::atom_hover_leave))
            .w_full()
            .min_h(px(min_height))
            .max_h(px(max_height))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .font({
                let mut font = p::ui_font();
                font.weight = font_weight;
                font
            })
            .text_size(px(text_size))
            .line_height(px(line_height))
            .text_color(p::text())
            .when(show_line_numbers, |input| input.pl(px(EDITOR_GUTTER_WIDTH)))
            .when(disabled, |input| input.opacity(0.55))
            .child(PromptTextElement { input: cx.entity() })
    }
}

impl Focusable for PromptInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn primary_modifier_bindings_resolve_for_the_host(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            init(cx);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let home = keymap
                .bindings_for_action(&Home)
                .filter_map(|binding| binding.keystrokes().first())
                .any(|keystroke| keystroke.key() == "left" && keystroke.modifiers().secondary(cx));
            assert!(
                home,
                "secondary-left resolves to the platform's primary modifier"
            );
        });
    }

    #[gpui::test]
    fn blinking_caret_keeps_unrelated_cached_view_ranges_valid(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        struct Sibling(Rc<Cell<usize>>);
        impl Render for Sibling {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                div().size_full().bg(gpui::rgb(0xcccccc))
            }
        }
        struct Root {
            visible: Rc<Cell<bool>>,
            sibling: Entity<Sibling>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let visible = self.visible.clone();
                div()
                    .size_full()
                    .flex()
                    .child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                let visible = visible.clone();
                                let cursor = fill(
                                    Bounds::new(bounds.origin, size(px(1.0), px(16.0))),
                                    gpui::rgb(0x123456),
                                );
                                window.paint_retained_cached(
                                    Rc::new(move |window, _| {
                                        paint_caret_phase(window, &cursor, visible.get());
                                        u64::from(visible.get())
                                    }),
                                    cx,
                                );
                            },
                        )
                        .size(px(20.0)),
                    )
                    .child(
                        gpui::AnyView::from(self.sibling.clone())
                            .cached(gpui::StyleRefinement::default().w(px(100.0)).h_full()),
                    )
            }
        }
        let visible = Rc::new(Cell::new(true));
        let renders = Rc::new(Cell::new(0));
        let (root, cx) = cx.add_window_view(|_, cx| Root {
            visible: visible.clone(),
            sibling: cx.new(|_| Sibling(renders.clone())),
        });
        cx.run_until_parked();
        let before = renders.get();
        for phase in [false, true, false, true] {
            visible.set(phase);
            cx.update(|window, _| window.request_retained_repaint());
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(renders.get(),before,"a caret blink must not invalidate an unrelated cached panel on the next input frame");
        }
    }

    #[gpui::test]
    fn up_and_down_move_the_caret_one_line_across_hard_lines(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(fluid_ui::Theme::light()));
        cx.update(crate::shell::host::ManualClock::install);
        struct Root(Entity<PromptInput>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        let (root, cx) = cx.add_window_view(|_, cx| {
            let input = PromptInput::build(cx, "");
            input.update(cx, |input, cx| input.set_content("abc\ndef\nghi", cx));
            Root(input)
        });
        cx.run_until_parked();
        let input = root.read_with(cx, |root, _| root.0.clone());
        let caret = |input: &Entity<PromptInput>, cx: &mut gpui::VisualTestContext| {
            input.read_with(cx, |input, _| input.selected_range.clone())
        };
        input.update_in(cx, |input, window, cx| {
            input.move_to_point(input.point_after_atoms(4), cx);
            input.down(&Down, window, cx);
        });
        assert_eq!(caret(&input, cx), 8..8, "down from line 2 lands on line 3");
        input.update_in(cx, |input, window, cx| input.up(&Up, window, cx));
        assert_eq!(caret(&input, cx), 4..4, "up from line 3 lands on line 2");
        input.update_in(cx, |input, window, cx| input.up(&Up, window, cx));
        assert_eq!(caret(&input, cx), 0..0, "up from line 2 lands on line 1");
    }

    #[gpui::test]
    fn the_focus_bar_enlarges_one_line_and_returns_the_composer_unchanged(
        cx: &mut gpui::TestAppContext,
    ) {
        let input = cx.update(|cx| {
            let input = PromptInput::build(cx, "Ask anything");
            input.update(cx, |input, cx| input.set_max_height(MAX_HEIGHT, cx));
            input
        });
        let metrics = |input: &PromptInput| {
            (
                input.single_line,
                input.text_size,
                input.line_height,
                input.max_height,
                input.placeholder.clone(),
            )
        };
        let before = input.read_with(cx, |input, _| metrics(input));
        assert_eq!(before.1, 14.0);
        assert_eq!(before.2, LINE_HEIGHT);
        input.update(cx, |input, cx| {
            input.set_focus_bar(true, "What should Chro look at?", cx);
            // A second open must not record the focus bar's own metrics as
            // the composer's.
            input.set_focus_bar(true, "What should Chro look at?", cx);
        });
        assert_eq!(
            input.read_with(cx, |input, _| metrics(input)),
            (
                true,
                FOCUS_BAR_TEXT_SIZE,
                FOCUS_BAR_LINE_HEIGHT,
                FOCUS_BAR_LINE_HEIGHT,
                "What should Chro look at?".into()
            )
        );
        input.update(cx, |input, cx| {
            input.set_focus_bar(false, "Ask anything", cx)
        });
        assert_eq!(input.read_with(cx, |input, _| metrics(input)), before);
    }

    #[test]
    fn file_drag_placeholder_never_hides_existing_draft_content() {
        assert!(drop_placeholder_visible(true, true, true, true));
        assert!(!drop_placeholder_visible(false, true, true, true));
        assert!(!drop_placeholder_visible(true, false, true, true));
        assert!(!drop_placeholder_visible(true, true, false, true));
    }

    #[test]
    fn feedback_accepts_control_enter_without_changing_other_inputs() {
        assert_eq!(input_key_context(false), KEY_CONTEXT);
        assert!(input_key_context(true)
            .split_whitespace()
            .any(|value| value == KEY_CONTEXT));
        assert!(input_key_context(true).contains("ControlSubmit"));
    }

    #[test]
    fn the_caret_blinks_on_then_off_in_half_second_phases() {
        assert_eq!(
            caret_blink_phase(Duration::ZERO),
            (true, Duration::from_millis(500))
        );
        assert_eq!(
            caret_blink_phase(Duration::from_millis(499)),
            (true, Duration::from_millis(1))
        );
        assert_eq!(
            caret_blink_phase(Duration::from_millis(500)),
            (false, Duration::from_millis(500))
        );
        assert_eq!(
            caret_blink_phase(Duration::from_millis(1_250)),
            (true, Duration::from_millis(250))
        );
    }

    #[test]
    fn an_inactive_window_does_not_schedule_caret_blinks_for_its_retained_focus() {
        assert!(!caret_window_focused(true, false));
        assert!(!caret_window_focused(false, true));
        assert!(!caret_window_focused(false, false));
        assert!(caret_window_focused(true, true));
    }

    #[test]
    fn utf16_offsets_round_trip_for_emoji() {
        let content = "A🤖B";
        let mut utf8 = 0;
        for ch in content.chars().take(2) {
            utf8 += ch.len_utf8();
        }
        assert_eq!(utf8, 5);
        assert_eq!(content[..utf8].encode_utf16().count(), 3);
    }

    #[test]
    fn composer_zero_width_sentinels_are_removed_without_moving_the_visible_caret() {
        let content = "a\u{200b}🤖\u{200b}b";
        assert_eq!(
            strip_zero_width_space_with_cursor(content, 11),
            ("a🤖b".to_string(), 5)
        );
        assert_eq!(
            strip_zero_width_space_with_cursor(content, 4),
            ("a🤖b".to_string(), 1)
        );
        let raw_after_emoji = utf16_offset_to_utf8(content, 4);
        assert_eq!(raw_after_emoji, 8);
        assert_eq!(
            strip_zero_width_space_with_cursor(content, raw_after_emoji).1,
            5
        );
    }

    #[test]
    fn modified_arrow_word_boundaries_follow_native_whitespace_and_punctuation_steps() {
        let content = "alpha  beta!";
        assert_eq!(next_word_boundary(content, 0), 5);
        assert_eq!(next_word_boundary(content, 5), 11);
        assert_eq!(next_word_boundary(content, 11), 12);
        assert_eq!(next_word_boundary(content, 12), 12);
        assert_eq!(previous_word_boundary(content, 12), 11);
        assert_eq!(previous_word_boundary(content, 11), 7);
        assert_eq!(previous_word_boundary(content, 7), 0);
        assert_eq!(previous_word_boundary(content, 0), 0);
        assert_eq!(word_range_at(content, 8), 7..11);
        assert_eq!(word_range_at(content, 6), 5..7);
        assert_eq!(paragraph_range_at("one\ntwo\nthree", 5), 4..8);
    }

    #[test]
    fn pinned_height_contract_is_24_to_192_pixels() {
        assert_eq!(MIN_HEIGHT, 24.0);
        assert_eq!(MAX_HEIGHT, 192.0);
        assert_eq!(LINE_HEIGHT, 20.0);
    }

    #[test]
    fn inline_atom_display_reserves_flow_space_without_entering_the_edit_buffer() {
        let blue: Hsla = gpui::rgb(0x3366ff).into();
        let background = Hsla { a: 0.1, ..blue };
        let display = build_prompt_display(
            "before after",
            &[PromptInlineAtom {
                id: 7,
                text_offset: 7,
                label: "@main file.rs".into(),
                payload: "file:src/main.rs".into(),
                tooltip: None,
                foreground: blue,
                background,
            }],
        );
        assert_eq!(display.atoms[0].content_offset, 7);
        assert!(!display.text.contains('×'));
        assert!(display.text.contains("@main\u{00a0}file.rs"));
        assert_eq!(
            content_to_display_index(7, "before after".len(), &display.atoms),
            display.atoms[0].display_range.end
        );

        let data = PromptLayoutData {
            lines: Vec::new(),
            bounds: None,
            line_height: px(LINE_HEIGHT),
            content_len: "before after".len(),
            display_len: display.text.len(),
            atoms: display.atoms,
        };
        assert_eq!(
            data.display_to_content(data.atoms[0].display_range.start),
            7
        );
        assert_eq!(data.display_to_content(data.atoms[0].display_range.end), 7);
        assert_eq!(data.display_to_content(data.display_len), 12);
    }

    #[test]
    fn masked_display_never_contains_the_write_only_secret_and_preserves_byte_geometry() {
        let secret = "sk-secret-123";
        let display = masked_prompt_display(secret);
        assert_eq!(display.len(), secret.len());
        assert!(display.bytes().all(|byte| byte == b'*'));
        assert!(!display.contains(secret));
    }

    #[test]
    fn inline_atoms_follow_text_edits_and_select_all_removes_the_mixed_document() {
        let blue: Hsla = gpui::rgb(0x3366ff).into();
        let mut atoms = vec![PromptInlineAtom {
            id: 1,
            text_offset: 7,
            label: "@main.rs".into(),
            payload: "file:src/main.rs".into(),
            tooltip: None,
            foreground: blue,
            background: Hsla { a: 0.1, ..blue },
        }];
        assert_eq!(
            build_prompt_logical_text("before after", &atoms),
            "before @main.rsafter"
        );

        update_inline_atom_offsets(&mut atoms, 0..0, 4, false);
        assert_eq!(atoms[0].text_offset, 11);
        update_inline_atom_offsets(&mut atoms, 0..16, 0, true);
        assert!(atoms.is_empty());
    }

    #[test]
    fn atom_boundaries_keep_before_between_and_after_caret_positions_distinct() {
        let blue: Hsla = gpui::rgb(0x3366ff).into();
        let atom = |id, label: &'static str| PromptInlineAtom {
            id,
            text_offset: 1,
            label: label.into(),
            payload: label.into(),
            tooltip: None,
            foreground: blue,
            background: Hsla { a: 0.1, ..blue },
        };
        let display = build_prompt_display("ab", &[atom(1, "@one"), atom(2, "@two")]);
        let before = document_point_to_display_index(
            DocumentPoint {
                text_offset: 1,
                atom_boundary: 0,
            },
            &display.atoms,
        );
        let between = document_point_to_display_index(
            DocumentPoint {
                text_offset: 1,
                atom_boundary: 1,
            },
            &display.atoms,
        );
        let after = document_point_to_display_index(
            DocumentPoint {
                text_offset: 1,
                atom_boundary: 2,
            },
            &display.atoms,
        );
        assert_eq!(before, display.atoms[0].display_range.start);
        assert_eq!(between, display.atoms[0].display_range.end);
        assert_eq!(after, display.atoms[1].display_range.end);

        let data = PromptLayoutData {
            lines: Vec::new(),
            bounds: None,
            line_height: px(LINE_HEIGHT),
            content_len: 2,
            display_len: display.text.len(),
            atoms: display.atoms,
        };
        assert_eq!(
            data.display_to_document_point(between),
            DocumentPoint {
                text_offset: 1,
                atom_boundary: 1,
            }
        );
        assert_eq!(
            data.atom_range_for_display_index(data.atoms[1].display_range.start + 1),
            Some((
                DocumentPoint {
                    text_offset: 1,
                    atom_boundary: 1,
                },
                DocumentPoint {
                    text_offset: 1,
                    atom_boundary: 2,
                },
            ))
        );
    }

    #[test]
    fn mixed_document_replacement_can_insert_or_select_between_shared_anchor_atoms() {
        let blue: Hsla = gpui::rgb(0x3366ff).into();
        let atom = |id, label: &'static str| PromptInlineAtom {
            id,
            text_offset: 1,
            label: label.into(),
            payload: label.into(),
            tooltip: None,
            foreground: blue,
            background: Hsla { a: 0.1, ..blue },
        };
        let mut atoms = vec![atom(1, "@one"), atom(2, "@two")];
        let between = DocumentPoint {
            text_offset: 1,
            atom_boundary: 1,
        };
        assert_eq!(
            replace_inline_atom_document_range(&mut atoms, between, between, 1, false),
            0
        );
        assert_eq!(atoms[0].text_offset, 1, "the preceding atom stays put");
        assert_eq!(
            atoms[1].text_offset, 2,
            "the following atom shifts past input"
        );
        assert_eq!(build_prompt_logical_text("aXb", &atoms), "a@oneX@twob");

        let mut atoms = vec![atom(1, "@one"), atom(2, "@two")];
        let before = DocumentPoint {
            text_offset: 1,
            atom_boundary: 0,
        };
        let after_first = DocumentPoint {
            text_offset: 1,
            atom_boundary: 1,
        };
        assert_eq!(
            build_prompt_logical_range("ab", &atoms, before, after_first),
            "@one"
        );
        assert_eq!(
            replace_inline_atom_document_range(&mut atoms, before, after_first, 0, false),
            0
        );
        assert_eq!(atoms.len(), 1);
        assert_eq!(atoms[0].label.as_ref(), "@two");
        assert_eq!(atoms[0].text_offset, 1);
    }

    #[test]
    fn multiline_enter_contract_matches_the_original_composer() {
        let outcome = |key| enter_outcome(false, false, false, false, key);
        assert_eq!(outcome(EnterKeyKind::Secondary), EnterOutcome::Submit);
        assert_eq!(outcome(EnterKeyKind::Plain), EnterOutcome::Newline);
        assert_eq!(outcome(EnterKeyKind::Shift), EnterOutcome::Newline);
    }

    #[test]
    fn composition_suppresses_every_enter_command() {
        for key in [
            EnterKeyKind::Secondary,
            EnterKeyKind::Plain,
            EnterKeyKind::Shift,
        ] {
            assert_eq!(
                enter_outcome(false, true, false, false, key),
                EnterOutcome::Ignore
            );
        }
    }

    #[test]
    fn disabled_input_suppresses_every_enter_command() {
        for key in [
            EnterKeyKind::Secondary,
            EnterKeyKind::Plain,
            EnterKeyKind::Shift,
        ] {
            assert_eq!(
                enter_outcome(true, false, false, false, key),
                EnterOutcome::Ignore
            );
        }
    }

    #[test]
    fn single_line_and_plain_submit_modes_keep_their_special_contract() {
        assert_eq!(
            enter_outcome(false, false, true, false, EnterKeyKind::Plain),
            EnterOutcome::Submit
        );
        assert_eq!(
            enter_outcome(false, false, true, false, EnterKeyKind::Shift),
            EnterOutcome::Newline
        );
        assert_eq!(
            enter_outcome(false, false, true, true, EnterKeyKind::Plain),
            EnterOutcome::Submit
        );
        assert_eq!(
            enter_outcome(false, false, true, true, EnterKeyKind::Shift),
            EnterOutcome::Submit
        );
    }

    #[test]
    fn undo_history_coalesces_typing_and_keeps_semantic_edits_separate() {
        let snapshot = |text: &str| EditSnapshot {
            content: SharedString::from(text.to_string()),
            inline_atoms: Vec::new(),
            selected_range: text.len()..text.len(),
            selection_start_atom_boundary: 0,
            selection_end_atom_boundary: 0,
            selection_reversed: false,
            all_selected: false,
        };
        let start = ui_core::host::Tick(0);
        let mut history = EditHistory::default();
        history.record(snapshot(""), EditKind::Insert, false, start);
        history.record(
            snapshot("a"),
            EditKind::Insert,
            false,
            start.saturating_add(Duration::from_millis(100)),
        );
        assert_eq!(history.undo.len(), 1, "a typing run is one native undo");

        history.record(
            snapshot("ab"),
            EditKind::Replace,
            true,
            start.saturating_add(Duration::from_millis(150)),
        );
        assert_eq!(history.undo.len(), 2, "completion/paste is its own undo");
        assert_eq!(
            history.undo(snapshot("ab@file")).unwrap().content.as_ref(),
            "ab"
        );
        assert_eq!(history.undo(snapshot("ab")).unwrap().content.as_ref(), "");
        assert_eq!(history.redo(snapshot("")).unwrap().content.as_ref(), "ab");
    }

    #[test]
    fn inline_atom_backspace_snapshot_is_lossless_for_native_undo() {
        let blue: Hsla = gpui::rgb(0x3366ff).into();
        let atom = PromptInlineAtom {
            id: 3,
            text_offset: 7,
            label: "@main.rs".into(),
            payload: r#"{"type":"file","content":"@main.rs","start":7,"end":15,"path":"src/main.rs","isFile":true}"#.into(),
            tooltip: None,
            foreground: blue,
            background: Hsla { a: 0.1, ..blue },
        };
        let before = EditSnapshot {
            content: "before after".into(),
            inline_atoms: vec![atom.clone()],
            selected_range: 7..7,
            selection_start_atom_boundary: 1,
            selection_end_atom_boundary: 1,
            selection_reversed: false,
            all_selected: false,
        };
        let after = EditSnapshot {
            inline_atoms: Vec::new(),
            ..before.clone()
        };
        let mut history = EditHistory::default();
        history.record(before, EditKind::Backspace, true, ui_core::host::Tick(0));
        let restored = history.undo(after).unwrap();
        assert_eq!(restored.inline_atoms, [atom]);
    }

    fn png() -> gpui::Image {
        gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0x89, b'P', b'N', b'G'])
    }

    fn text(text: &str) -> ClipboardEntry {
        ClipboardEntry::String(gpui::ClipboardString::new(text.into()))
    }

    #[test]
    fn only_an_unmasked_selection_goes_to_the_clipboard() {
        assert!(exports_selection(false, true));
        assert!(!exports_selection(false, false));
        assert!(!exports_selection(true, true));
        assert!(!exports_selection(true, false));
    }

    fn pasted_image() -> ui_core::host::Blob {
        ui_core::host::Blob {
            name: "pasted-image.png".into(),
            mime: "image/png".into(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        }
    }

    #[test]
    fn a_field_that_takes_images_pastes_them_instead_of_the_text_beside_them() {
        let clipboard = ui_core::host::Clipboard {
            text: Some("image.png".into()),
            files: vec![pasted_image()],
        };
        assert_eq!(
            clipboard_paste(clipboard),
            Some(PasteContent::Files(
                vec![pasted_image()],
                Some("image.png".into())
            ))
        );
    }

    #[test]
    fn a_text_field_pastes_the_text_beside_an_image_and_ignores_a_lone_image() {
        let entries = [ClipboardEntry::Image(png()), text("image.png")];
        assert_eq!(paste_text(&entries), Some("image.png".into()));
        assert_eq!(paste_text(&[ClipboardEntry::Image(png())]), None);
    }

    #[test]
    fn pasted_text_uses_line_feeds() {
        assert_eq!(paste_text(&[text("a\r\nb")]), Some("a\nb".into()));
        assert_eq!(
            clipboard_paste(ui_core::host::Clipboard {
                text: Some("a\r\nb".into()),
                files: Vec::new(),
            }),
            Some(PasteContent::Text("a\nb".into()))
        );
    }
}
