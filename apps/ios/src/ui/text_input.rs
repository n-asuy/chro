//! Single-line text field for iOS and the macOS development window, implementing
//! the full UIKit `EntityInputHandler` contract (virtual keyboard, UTF-16
//! extent and selection updates, composition, Return-to-submit) and presenting
//! the native iOS floating edit menu (`Cut`, `Copy`, `Paste`, `Select All`) on
//! long press or tapping an already-focused caret.
use crate::bridge::edit_menu::{self, EditAction, EditMenuSpec};
use crate::theme::ThemeExt;
use gpui::prelude::FluentBuilder;
use gpui::{
    actions, div, fill, point, px, relative, size, App, AppContext, Autocapitalize, Bounds,
    ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    Hitbox, HitboxBehavior, InteractiveElement, IntoElement, KeyBinding, LayoutId, LongPressEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels,
    Point, Render, ShapedLine, SharedString, Style, Styled, TextAlign, TextInputAction,
    TextInputConfiguration, TextRun, TouchPhase, UTF16Selection, UnderlineStyle, Window,
};
use std::ops::Range;
use std::rc::Rc;

actions!(
    chro_text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Submit,
    ]
);

const KEY_CONTEXT: &str = "ChroTextInput";
const MASK: char = '\u{2022}';
const CARET_WIDTH: Pixels = px(1.5);
const CARET_TAP_SLOP: Pixels = px(24.0);

type ChangeHandler = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;

fn bind_keys(cx: &mut App) {
    struct Bound;
    impl gpui::Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("cmd-a", SelectAll, ctx),
        KeyBinding::new("cmd-v", Paste, ctx),
        KeyBinding::new("cmd-c", Copy, ctx),
        KeyBinding::new("cmd-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("enter", Submit, ctx),
    ]);
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_x: Pixels,
    is_selecting: bool,
    bare: bool,
    masked: bool,
    invalid: bool,
    compact: bool,
    native_dirty: bool,
    on_change: Option<ChangeHandler>,
    on_submit: Option<ChangeHandler>,
}

impl TextInput {
    pub fn build(cx: &mut App, placeholder: impl Into<SharedString>) -> Entity<Self> {
        bind_keys(cx);
        let placeholder = placeholder.into();
        cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.0),
            is_selecting: false,
            bare: false,
            masked: false,
            invalid: false,
            compact: false,
            native_dirty: false,
            on_change: None,
            on_submit: None,
        })
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    pub fn set_content(&mut self, content: impl Into<SharedString>, cx: &mut Context<Self>) {
        let shared: SharedString = content.into();
        self.content = shared.to_string();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        if self.content.is_empty() {
            self.last_layout = None;
        }
        self.native_dirty = true;
        cx.notify();
    }

    pub fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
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

    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
    }

    pub fn set_invalid(&mut self, invalid: bool, cx: &mut Context<Self>) {
        if self.invalid != invalid {
            self.invalid = invalid;
            cx.notify();
        }
    }

    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
    }

    pub fn set_on_change(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_change = Some(Rc::new(handler));
    }

    pub fn set_on_submit(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_submit = Some(Rc::new(handler));
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    #[cfg(test)]
    pub fn painted_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    fn focus_for_editing(&self, window: &mut Window, cx: &mut Context<Self>) {
        edit_menu::ensure_text_input_responder(window);
        window.focus(&self.focus_handle, cx);
        if self.focus_handle.is_focused(window) {
            edit_menu::set_focused_input(cx.entity_id(), self.masked);
            window.request_virtual_keyboard();
        }
    }

    /// Focuses the field, opens the virtual keyboard, and presents the native
    /// iOS edit menu (`Cut` / `Copy` / `Paste` / `Select All`) over the caret
    /// or current selection.
    pub fn open_edit_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_for_editing(window, cx);
        let target = self.menu_target_bounds(window);
        let range = self.sanitize_range(self.selected_range.clone());
        let spec = EditMenuSpec {
            target,
            can_cut: !range.is_empty() && !self.masked,
            can_copy: !range.is_empty() && !self.masked,
            can_paste: edit_menu::clipboard_has_text(cx),
            can_select_all: !self.content.is_empty() && range != (0..self.content.len()),
        };
        let weak = cx.entity().downgrade();
        edit_menu::present(spec, window, cx, move |action, window, cx| {
            weak.update(cx, |this, cx| this.apply_edit_action(action, window, cx))
                .ok();
        });
    }

    fn apply_edit_action(
        &mut self,
        action: EditAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EditAction::Cut => self.cut(&Cut, window, cx),
            EditAction::Copy => self.copy(&Copy, window, cx),
            EditAction::Paste => {
                if let Some(text) = edit_menu::read_clipboard_text(cx) {
                    self.replace_text_in_range(None, &sanitize_single_line(&text), window, cx);
                }
            }
            EditAction::SelectAll => {
                self.selected_range = 0..self.content.len();
                self.selection_reversed = false;
                window.notify_text_selection_changed(&self.focus_handle);
                cx.notify();
                let weak = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    weak.update(cx, |this, cx| this.open_edit_menu(window, cx))
                        .ok();
                });
            }
        }
    }

    fn menu_target_bounds(&self, window: &Window) -> Bounds<Pixels> {
        let Some(bounds) = self.last_bounds else {
            return Bounds::new(point(px(0.0), px(0.0)), size(px(2.0), window.line_height()));
        };
        let range = self.sanitize_range(self.selected_range.clone());
        let (start, end) = (self.to_display(range.start), self.to_display(range.end));
        let left = self.line_left(&bounds);
        let (x0, x1) = match self.last_layout.as_ref() {
            Some(line) if !self.content.is_empty() => {
                (line.x_for_index(start), line.x_for_index(end))
            }
            _ => (px(0.0), px(0.0)),
        };
        let from = (left + x0.min(x1)).clamp(bounds.left(), bounds.right());
        let to = (left + x0.max(x1))
            .clamp(from, bounds.right())
            .max(from + px(2.0));
        Bounds::from_corners(point(from, bounds.top()), point(to, bounds.bottom()))
    }

    fn is_near_caret(&self, position: Point<Pixels>) -> bool {
        let Some(bounds) = self.last_bounds else {
            return true;
        };
        let caret_x = match self.last_layout.as_ref() {
            Some(line) if !self.content.is_empty() => {
                self.line_left(&bounds) + line.x_for_index(self.to_display(self.cursor_offset()))
            }
            _ => bounds.left(),
        };
        (position.x - caret_x).abs() <= CARET_TAP_SLOP
    }

    fn clamp_boundary(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.content.len());
        while !self.content.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn sanitize_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.clamp_boundary(range.start);
        let end = self.clamp_boundary(range.end).max(start);
        start..end
    }

    fn display_text(&self) -> SharedString {
        if self.masked {
            mask_text(&self.content).into()
        } else {
            SharedString::from(self.content.clone())
        }
    }

    fn to_display(&self, offset: usize) -> usize {
        let offset = self.clamp_boundary(offset);
        if self.masked {
            masked_offset(&self.content, offset)
        } else {
            offset
        }
    }

    fn content_offset_of(&self, offset: usize) -> usize {
        if self.masked {
            content_offset(&self.content, offset)
        } else {
            self.clamp_boundary(offset)
        }
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.native_dirty = false;
        edit_menu::dismiss(window);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
        if let Some(handler) = self.on_change.clone() {
            let content = self.content.clone();
            window.defer(cx, move |window, cx| {
                handler(&content, window, cx);
            });
        }
    }

    fn fire_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        edit_menu::dismiss(window);
        if let Some(handler) = self.on_submit.clone() {
            let content = self.content.clone();
            window.defer(cx, move |window, cx| {
                handler(&content, window, cx);
            });
        }
    }

    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        self.fire_submit(window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            self.selected_range = prev..self.clamp_boundary(self.selected_range.end);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            self.selected_range = self.clamp_boundary(self.selected_range.start)..next;
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = edit_menu::read_clipboard_text(cx) {
            self.replace_text_in_range(None, &sanitize_single_line(&text), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.sanitize_range(self.selected_range.clone());
        if !range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.sanitize_range(self.selected_range.clone());
        if !range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_focused = self.focus_handle.is_focused(window);
        let old_selection = self.sanitize_range(self.selected_range.clone());
        let old_cursor = self.cursor_offset();

        self.focus_for_editing(window, cx);
        self.is_selecting = true;

        let at = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            edit_menu::dismiss(window);
            self.select_to(at, window, cx);
            return;
        }

        let tapped_active_selection = !old_selection.is_empty() && old_selection.contains(&at);
        let tapped_focused_caret = was_focused
            && old_selection.is_empty()
            && (self.content.is_empty()
                || (at == old_cursor && self.is_near_caret(event.position)));
        if was_focused && (tapped_active_selection || tapped_focused_caret) {
            self.open_edit_menu(window, cx);
        } else {
            edit_menu::dismiss(window);
            self.move_to(at, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_long_press(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = false;
        let at = self.index_for_mouse_position(position);
        let selection = self.sanitize_range(self.selected_range.clone());
        if selection.is_empty() || !selection.contains(&at) {
            self.selected_range = at..at;
            self.selection_reversed = false;
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        }
        self.open_edit_menu(window, cx);
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.clamp_boundary(offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        self.clamp_boundary(if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        })
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return self.content.len();
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.content_offset_of(line.closest_index_for_x(position.x - self.line_left(bounds)))
    }

    fn line_left(&self, bounds: &Bounds<Pixels>) -> Pixels {
        bounds.left() - self.scroll_x
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.clamp_boundary(offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        Self::utf8_offset_for_utf16(&self.content, offset)
    }

    fn utf8_offset_for_utf16(text: &str, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in text.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..self.clamp_boundary(offset)]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let range = self.sanitize_range(range.clone());
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.sanitize_range(
            self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end),
        )
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        let offset = self.clamp_boundary(offset);
        self.content[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let offset = self.clamp_boundary(offset);
        self.content[offset..]
            .chars()
            .next()
            .map_or(self.content.len(), |c| offset + c.len_utf8())
    }
}

fn sanitize_single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // On iOS the Return key arrives as `insertText("\n")`. Commit a
        // single-line field instead of inserting a line break.
        if new_text == "\n" || new_text == "\r\n" {
            if self.marked_range.take().is_some() {
                window.notify_text_input_changed(&self.focus_handle);
                cx.notify();
            }
            self.fire_submit(window, cx);
            return;
        }
        let had_newline = new_text.contains('\n') || new_text.contains('\r');
        let cleaned = if had_newline {
            std::borrow::Cow::Owned(sanitize_single_line(new_text))
        } else {
            std::borrow::Cow::Borrowed(new_text)
        };
        let range = self.sanitize_range(
            range_utf16
                .as_ref()
                .map(|r| self.range_from_utf16(r))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content.replace_range(range.clone(), &cleaned);
        if self.content.is_empty() {
            self.last_layout = None;
        }
        let caret = range.start + cleaned.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.sanitize_range(
            range_utf16
                .as_ref()
                .map(|r| self.range_from_utf16(r))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content.replace_range(range.clone(), new_text);
        if self.content.is_empty() {
            self.last_layout = None;
        }
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|selection| {
                let start = Self::utf8_offset_for_utf16(new_text, selection.start);
                let end = Self::utf8_offset_for_utf16(new_text, selection.end).max(start);
                range.start + start..range.start + end
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let (start, end) = (self.to_display(range.start), self.to_display(range.end));
        let left = self.line_left(&bounds);
        let (x0, x1) = match self.last_layout.as_ref() {
            Some(line) if !self.content.is_empty() => {
                (line.x_for_index(start), line.x_for_index(end))
            }
            _ => (px(0.0), px(0.0)),
        };
        Some(Bounds::from_corners(
            point(left + x0, bounds.top()),
            point(left + x1, bounds.bottom()),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        if range_utf16.is_empty() {
            return Vec::new();
        }
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.index_for_mouse_position(point)))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_utf16(&range_utf16);
        self.selected_range = range;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        true
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        let mut config = TextInputConfiguration::default();
        if self.masked {
            config.autocorrect = false;
            config.suggestions = false;
            config.autocapitalize = Autocapitalize::None;
        }
        if self.on_submit.is_some() {
            config.input_action = TextInputAction::Done;
        }
        config
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct TextPrepaintState {
    line: Option<ShapedLine>,
    is_placeholder: bool,
    scroll_x: Pixels,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    hitbox: Hitbox,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = TextPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let p = cx.palette().clone();
        let input = self.input.read(cx);
        let is_placeholder = input.content.is_empty();
        let content = input.display_text();
        let selected_range = input.to_display(input.selected_range.start)
            ..input.to_display(input.selected_range.end);
        let cursor = if is_placeholder {
            0
        } else {
            input.to_display(input.cursor_offset())
        };
        let marked_range = input
            .marked_range
            .as_ref()
            .map(|r| input.to_display(r.start)..input.to_display(r.end));
        let style = window.text_style();

        let (display_text, text_color) = if is_placeholder {
            (input.placeholder.clone(), p.t400)
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match (marked_range.as_ref(), is_placeholder) {
            (Some(marked), false) => {
                let start = marked.start.min(display_text.len());
                let end = marked.end.clamp(start, display_text.len());
                [
                    TextRun {
                        len: start,
                        ..run.clone()
                    },
                    TextRun {
                        len: end - start,
                        underline: Some(UnderlineStyle {
                            color: Some(run.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..run.clone()
                    },
                    TextRun {
                        len: display_text.len() - end,
                        ..run
                    },
                ]
                .into_iter()
                .filter(|run| run.len > 0)
                .collect()
            }
            _ => vec![run],
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = if is_placeholder {
            px(0.0)
        } else {
            line.x_for_index(cursor)
        };
        let scroll_x = if is_placeholder {
            px(0.0)
        } else {
            scroll_to_reveal(input.scroll_x, cursor_pos, line.width, bounds.size.width)
        };
        let left = bounds.left() - scroll_x;
        let (selection, cursor) = if is_placeholder || selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(left + cursor_pos, bounds.top()),
                        size(CARET_WIDTH, bounds.bottom() - bounds.top()),
                    ),
                    p.primary,
                )),
            )
        } else {
            let mut highlight = p.primary;
            highlight.a = 0.25;
            (
                Some(fill(
                    Bounds::from_corners(
                        point(left + line.x_for_index(selected_range.start), bounds.top()),
                        point(left + line.x_for_index(selected_range.end), bounds.bottom()),
                    ),
                    highlight,
                )),
                None,
            )
        };
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        TextPrepaintState {
            line: Some(line),
            is_placeholder,
            scroll_x,
            cursor,
            selection,
            hitbox,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, native_dirty) = {
            let input = self.input.read(cx);
            (input.focus_handle.clone(), input.native_dirty)
        };
        if native_dirty {
            window.notify_text_input_changed(&focus_handle);
        }
        edit_menu::ensure_text_input_responder(window);
        if focus_handle.is_focused(window) {
            edit_menu::set_focused_input(self.input.entity_id(), self.input.read(cx).masked);
        } else {
            edit_menu::clear_focused_input(self.input.entity_id());
        }
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let hitbox = prepaint.hitbox.clone();
        let entity = self.input.clone();
        window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.phase == TouchPhase::Started
                && !window.default_prevented()
                && hitbox.is_hovered(window)
            {
                window.prevent_default();
                cx.stop_propagation();
                let position = event.position;
                entity.update(cx, |input, cx| input.on_long_press(position, window, cx));
            }
        });

        let line = prepaint.line.take().unwrap();
        let scroll_x = prepaint.scroll_x;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection);
            }
            line.paint(
                point(bounds.left() - scroll_x, bounds.top()),
                window.line_height(),
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();

            if focus_handle.is_focused(window) {
                if let Some(cursor) = prepaint.cursor.take() {
                    window.paint_quad(cursor);
                }
            }
        });

        let stored_line = (!prepaint.is_placeholder).then_some(line);
        self.input.update(cx, |input, _cx| {
            input.last_layout = stored_line;
            input.last_bounds = Some(bounds);
            input.scroll_x = scroll_x;
            input.native_dirty = false;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let focused = self.focus_handle.is_focused(window);
        let bare = self.bare;
        let compact = self.compact;
        let fade = |c: gpui::Hsla, a: f32| gpui::Hsla { a: c.a * a, ..c };
        let border_color = if self.invalid {
            p.destructive
        } else if focused {
            if compact {
                fade(p.primary, 0.7)
            } else {
                p.primary
            }
        } else if compact {
            fade(p.fg, 0.2)
        } else {
            p.border
        };
        let field_bg = if compact { p.bg } else { p.bg80 };

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .flex()
            .items_center()
            .w_full()
            .when(bare, |this| this.min_h(px(24.0)).text_color(p.fg))
            .when(!bare, |this| {
                this.text_size(px(13.0))
                    .text_color(p.fg)
                    .line_height(px(18.0))
                    .h(px(if compact { 28.0 } else { 32.0 }))
                    .px(px(if compact { 9.0 } else { 10.0 }))
                    .rounded(px(if compact { 4.0 } else { 6.0 }))
                    .bg(field_bg)
                    .border_1()
                    .border_color(border_color)
            })
            .child(TextElement { input: cx.entity() })
    }
}

fn scroll_to_reveal(
    previous: Pixels,
    caret_x: Pixels,
    line_width: Pixels,
    viewport: Pixels,
) -> Pixels {
    let visible = (viewport - CARET_WIDTH).max(px(0.0));
    let max_scroll = (line_width - visible).max(px(0.0));
    let scroll = if caret_x < previous {
        caret_x
    } else if caret_x > previous + visible {
        caret_x - visible
    } else {
        previous
    };
    scroll.clamp(px(0.0), max_scroll)
}

fn mask_text(content: &str) -> String {
    content.chars().map(|_| MASK).collect()
}

fn masked_offset(content: &str, offset: usize) -> usize {
    content[..offset.min(content.len())].chars().count() * MASK.len_utf8()
}

fn content_offset(content: &str, masked: usize) -> usize {
    let chars = masked / MASK.len_utf8();
    content
        .char_indices()
        .nth(chars)
        .map_or(content.len(), |(i, _)| i)
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, TouchEvent, TouchId};

    struct Host(Entity<TextInput>);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(280.0)).child(self.0.clone())
        }
    }

    #[gpui::test]
    fn keyboard_paste_flattens_lines_without_submitting(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| Host(TextInput::build(cx, "")));
        let input = host.read_with(cx, |host, _| host.0.clone());
        input.update_in(cx, |input, window, cx| {
            input.set_on_submit(|_, _, _| panic!("paste submitted the field"));
            input.set_content("前後", cx);
            input.set_selected_text_range(1..1, window, cx);
            for text in ["https://x.com/example", "\n", "one\r\ntwo\nthree", "\r\n"] {
                input.replace_text_in_range(None, edit_menu::paste_for_insertion(text), window, cx);
            }
            assert_eq!(input.content(), "前https://x.com/example one two three 後");
        });
        cx.run_until_parked();
    }

    #[cfg(not(target_os = "ios"))]
    #[gpui::test]
    fn masked_selection_cannot_be_copied_or_cut(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| Host(TextInput::build(cx, "")));
        let input = host.read_with(cx, |host, _| host.0.clone());
        input.update_in(cx, |input, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            input.set_content("secret", cx);
            input.set_masked(true);
            input.set_selected_text_range(0..6, window, cx);
            input.open_edit_menu(window, cx);
            let spec = edit_menu::active_spec_for_tests().unwrap();
            assert!(!spec.can_copy && !spec.can_cut && spec.can_paste);
            assert!(!edit_menu::allows_copy_or_cut());
            input.copy(&Copy, window, cx);
            input.cut(&Cut, window, cx);
            assert_eq!(input.content(), "secret");
            assert_eq!(
                edit_menu::read_clipboard_text(cx).as_deref(),
                Some("unchanged")
            );
            input.set_masked(false);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(edit_menu::allows_copy_or_cut());
    }

    #[gpui::test]
    fn tapping_focuses_exposes_uikit_contract_and_submits_on_ios_return(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let submitted = Rc::new(std::cell::RefCell::new(None::<String>));
        let (host, cx) = {
            let submitted = submitted.clone();
            cx.add_window_view(move |_, cx| {
                let input = TextInput::build(cx, "Describe in your own words…");
                input.update(cx, |input, _| {
                    input.set_bare(true);
                    let submitted = submitted.clone();
                    input.set_on_submit(move |value, _, _| {
                        *submitted.borrow_mut() = Some(value.to_owned());
                    });
                });
                Host(input)
            })
        };
        let input = host.read_with(cx, |h, _| h.0.clone());
        cx.run_until_parked();

        let center = input.read_with(cx, |input, _| input.last_bounds.unwrap().center());
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: center,
                predicted_position: None,
                force: None,
            });
        }

        input.update_in(cx, |input, window, cx| {
            assert!(input.focus_handle().is_focused(window));
            assert!(input.accepts_text_input(window, cx));
            assert_eq!(input.text_length_utf16(window, cx), Some(0));
            assert_eq!(input.selected_range(), 0..0);

            input.replace_text_in_range(None, "自由記述の回答", window, cx);
            assert_eq!(input.content(), "自由記述の回答");
            assert_eq!(input.text_length_utf16(window, cx), Some(7));

            // Pressing Return on the iOS keyboard arrives as `insertText("\n")`.
            input.replace_text_in_range(None, "\n", window, cx);
        });
        assert_eq!(submitted.borrow().as_deref(), Some("自由記述の回答"));
    }

    // This test drives the menu recorded by edit_menu::non_ios.
    #[cfg(not(target_os = "ios"))]
    #[gpui::test]
    fn second_tap_on_focused_caret_opens_edit_menu_and_pastes(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("chro://pair?code=abc".into()))
        });

        let (host, cx) = cx.add_window_view(|_, cx| {
            let input = TextInput::build(cx, "chro://pair?code=... or paste the code");
            Host(input)
        });
        let input = host.read_with(cx, |h, _| h.0.clone());
        cx.run_until_parked();

        let caret_point = input.read_with(cx, |input, _| {
            let b = input.last_bounds.unwrap();
            point(b.left() + px(4.0), b.center().y)
        });
        // First tap focuses without popping up the edit menu.
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: caret_point,
                predicted_position: None,
                force: None,
            });
        }
        assert!(edit_menu::active_spec_for_tests().is_none());

        // Second tap on the focused caret presents Paste.
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(2),
                phase,
                position: caret_point,
                predicted_position: None,
                force: None,
            });
        }
        let spec = edit_menu::active_spec_for_tests().expect("edit menu presented");
        assert!(spec.can_paste);
        assert!(!spec.can_cut);
        assert!(!spec.can_copy);

        assert!(edit_menu::trigger_for_tests(EditAction::Paste));
        cx.run_until_parked();
        input.read_with(cx, |input, _| {
            assert_eq!(input.content(), "chro://pair?code=abc");
        });
    }
}
