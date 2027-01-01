//! A multi-line text field that wraps at its width and grows with its text, up
//! to `max_lines` when set (`lineLimit(1...5)`); past that it scrolls and keeps
//! the caret in view. It takes its font, size and colour from the element
//! around it. The keyboard, IME composition and the iOS delete key reach it
//! through the platform input handler; on macOS a few editing keys are bound
//! for the development window.
use crate::bridge::edit_menu::{self, EditAction, EditMenuSpec};
use crate::theme::ThemeExt;
use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, AvailableSpace, Bounds,
    ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, IntoElement, KeyBinding, LayoutId, LongPressEvent, MouseButton,
    MouseDownEvent, PaintQuad, Pixels, Point, ScrollEvent, SharedString, Style, TextAlign, TextRun,
    TouchPhase, UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use std::ops::Range;
use std::rc::Rc;

actions!(
    chro_text_area,
    [Backspace, Delete, Left, Right, Newline, SelectAll, Paste, Copy, Cut]
);

const KEY_CONTEXT: &str = "ChroTextArea";

type ChangeHandler = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;

/// One hard line of the shaped text and where it starts in the content.
struct ShapedLine {
    start: usize,
    line: WrappedLine,
    /// Its top, relative to the field.
    top: Pixels,
}

pub struct TextArea {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    enabled: bool,
    /// The fewest lines the field is tall.
    min_lines: usize,
    /// The most lines the field grows to; past them it scrolls.
    max_lines: Option<usize>,
    placeholder_color: Option<Hsla>,
    /// How far the text is scrolled up inside a field at its `max_lines`.
    scroll_top: Pixels,
    /// The caret moved: the next layout scrolls it into view.
    reveal_caret: bool,
    /// Programmatic edits notify the platform input session on the next paint.
    native_dirty: bool,
    lines: Vec<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    on_change: Option<ChangeHandler>,
}

impl TextArea {
    pub fn build(cx: &mut App) -> Entity<Self> {
        bind_keys(cx);
        cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: SharedString::default(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            enabled: true,
            min_lines: 1,
            max_lines: None,
            placeholder_color: None,
            scroll_top: px(0.),
            reveal_caret: false,
            native_dirty: false,
            lines: Vec::new(),
            bounds: None,
            line_height: px(18.),
            on_change: None,
        })
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// Replaces the text without reporting a change; the caret goes to the end.
    pub fn set_content(&mut self, content: impl Into<String>, cx: &mut Context<Self>) {
        let content = content.into();
        let end = content.len();
        self.set_content_and_caret(content, end, cx);
    }

    /// Replaces the text without reporting a change and puts the caret at
    /// `caret` (a byte offset, moved back to a character boundary).
    pub fn set_content_and_caret(
        &mut self,
        content: impl Into<String>,
        caret: usize,
        cx: &mut Context<Self>,
    ) {
        self.content = content.into();
        let caret = self.clamp_boundary(caret);
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        if self.content.is_empty() {
            self.lines.clear();
        }
        self.reveal_caret = true;
        self.native_dirty = true;
        cx.notify();
    }

    /// The selection as byte offsets into the content (empty at the caret).
    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    /// The placeholder's colour; the theme's faintest text by default.
    pub fn set_placeholder_color(&mut self, color: Hsla) {
        self.placeholder_color = Some(color);
    }

    pub fn set_min_lines(&mut self, lines: usize) {
        self.min_lines = lines.max(1);
    }

    pub fn set_max_lines(&mut self, lines: usize) {
        self.max_lines = Some(lines.max(self.min_lines));
    }

    /// A disabled field shows its text and takes no edits.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_on_change(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_change = Some(Rc::new(handler));
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn focus_for_editing(&self, window: &mut Window, cx: &mut Context<Self>) {
        edit_menu::ensure_text_input_responder(window);
        window.focus(&self.focus_handle, cx);
        if self.focus_handle.is_focused(window) {
            edit_menu::set_focused_input(cx.entity_id(), false);
            window.request_virtual_keyboard();
        }
    }

    /// Focuses the field, opens the virtual keyboard, and presents the native
    /// iOS edit menu (`Cut` / `Copy` / `Paste` / `Select All`) over the caret
    /// or current selection.
    pub fn open_edit_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled {
            return;
        }
        self.focus_for_editing(window, cx);
        let target = self.menu_target_bounds();
        let range = self.sanitize_range(self.selected_range.clone());
        let spec = EditMenuSpec {
            target,
            can_cut: !range.is_empty(),
            can_copy: !range.is_empty(),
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
        if !self.enabled {
            return;
        }
        match action {
            EditAction::Cut => self.cut(&Cut, window, cx),
            EditAction::Copy => self.copy(&Copy, window, cx),
            EditAction::Paste => {
                if let Some(text) = edit_menu::read_clipboard_text(cx) {
                    self.replace(None, &text, window, cx);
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

    fn menu_target_bounds(&self) -> Bounds<Pixels> {
        let Some(bounds) = self.bounds else {
            return Bounds::new(point(px(0.), px(0.)), size(px(2.), self.line_height));
        };
        let range = self.sanitize_range(self.selected_range.clone());
        let start = self
            .position_for_index(range.start)
            .unwrap_or_else(|| point(px(0.), px(0.)));
        let end = self.position_for_index(range.end).unwrap_or(start);
        if (end.y - start.y).abs() > px(1.) {
            return Bounds::new(
                bounds.origin + point(px(0.), start.y),
                size(
                    bounds.size.width.max(px(2.)),
                    (end.y - start.y) + self.line_height,
                ),
            );
        }
        let from = start.x.min(end.x).max(px(0.));
        let to = start.x.max(end.x).max(from + px(2.));
        Bounds::from_corners(
            bounds.origin + point(from, start.y),
            bounds.origin + point(to, start.y + self.line_height),
        )
    }

    fn is_near_caret(&self, position: Point<Pixels>) -> bool {
        let Some(bounds) = self.bounds else {
            return true;
        };
        let caret = self
            .position_for_index(self.cursor())
            .unwrap_or_else(|| point(px(0.), px(0.)));
        let caret_point = bounds.origin + point(caret.x, caret.y + self.line_height * 0.5);
        (position.x - caret_point.x).abs() <= px(24.)
            && (position.y - caret_point.y).abs() <= self.line_height + px(16.)
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_caret = true;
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

    fn cursor(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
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

    /// Replaces `range` (the selection when `None`) with `text`.
    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let range = self.sanitize_range(
            range
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content.replace_range(range.clone(), text);
        if self.content.is_empty() {
            self.lines.clear();
        }
        let caret = range.start + text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.changed(window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let start = self.previous_boundary(self.cursor());
            self.selected_range = start..self.selected_range.end;
        }
        self.replace(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let end = self.next_boundary(self.cursor());
            self.selected_range = self.selected_range.start..end;
        }
        self.replace(None, "", window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let at = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor())
        } else {
            self.selected_range.start
        };
        self.selected_range = at..at;
        self.reveal_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let at = if self.selected_range.is_empty() {
            self.next_boundary(self.cursor())
        } else {
            self.selected_range.end
        };
        self.selected_range = at..at;
        self.reveal_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(None, "\n", window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = edit_menu::read_clipboard_text(cx) {
            self.replace(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.sanitize_range(self.selected_range.clone());
        if !range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[range].to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let was_focused = self.focus_handle.is_focused(window);
        let old_selection = self.sanitize_range(self.selected_range.clone());
        let old_cursor = self.clamp_boundary(self.cursor());

        self.focus_for_editing(window, cx);
        let at = self.index_for_point(event.position);
        let tapped_active_selection = !old_selection.is_empty() && old_selection.contains(&at);
        let tapped_focused_caret = was_focused
            && old_selection.is_empty()
            && (self.content.is_empty()
                || (at == old_cursor && self.is_near_caret(event.position)));
        if was_focused && (tapped_active_selection || tapped_focused_caret) {
            self.open_edit_menu(window, cx);
            return;
        }
        edit_menu::dismiss(window);
        self.selected_range = at..at;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_long_press(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let at = self.index_for_point(position);
        let selection = self.sanitize_range(self.selected_range.clone());
        if selection.is_empty() || !selection.contains(&at) {
            self.selected_range = at..at;
            self.selection_reversed = false;
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        }
        self.open_edit_menu(window, cx);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        if self.max_lines.is_some() && delta.y != px(0.) {
            edit_menu::dismiss(window);
            self.scroll_top = (self.scroll_top - delta.y).max(px(0.));
            self.reveal_caret = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// The content offset nearest a window point.
    fn index_for_point(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.bounds else {
            return self.content.len();
        };
        let mut local = position - bounds.origin;
        local.y += self.scroll_top;
        let Some(shaped) = self
            .lines
            .iter()
            .rev()
            .find(|l| l.top <= local.y)
            .or(self.lines.first())
        else {
            return self.content.len();
        };
        let within = point(local.x, local.y - shaped.top);
        let index = match shaped
            .line
            .closest_index_for_position(within, self.line_height)
        {
            Ok(i) | Err(i) => i,
        };
        self.clamp_boundary(shaped.start + index.min(shaped.line.len()))
    }

    /// The caret's top-left for a content offset, relative to the field.
    fn position_for_index(&self, offset: usize) -> Option<Point<Pixels>> {
        if self.content.is_empty() || self.lines.is_empty() {
            return Some(point(px(0.), -self.scroll_top));
        }
        let shaped = self.lines.iter().rev().find(|l| l.start <= offset)?;
        let within = (offset - shaped.start).min(shaped.line.len());
        let position = shaped.line.position_for_index(within, self.line_height)?;
        Some(point(position.x, position.y + shaped.top - self.scroll_top))
    }

    fn utf16_to_utf8(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        for (i, c) in self.content.char_indices() {
            if utf16 >= offset {
                return i;
            }
            utf16 += c.len_utf16();
        }
        self.content.len()
    }

    fn utf8_to_utf16(&self, offset: usize) -> usize {
        self.content[..self.clamp_boundary(offset)]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_to_utf8(range.start)..self.utf16_to_utf8(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_to_utf16(range.start)..self.utf8_to_utf16(range.end)
    }
}

/// Installs the editing keys of the development window once.
fn bind_keys(cx: &mut App) {
    struct Bound;
    impl gpui::Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("enter", Newline, context),
        KeyBinding::new("cmd-a", SelectAll, context),
        KeyBinding::new("cmd-v", Paste, context),
        KeyBinding::new("cmd-c", Copy, context),
        KeyBinding::new("cmd-x", Cut, context),
    ]);
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.sanitize_range(self.range_from_utf16(&range_utf16));
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_owned())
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
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|r| self.range_from_utf16(&r));
        self.replace(range, text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let range = self.sanitize_range(
            range_utf16
                .map(|r| self.range_from_utf16(&r))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );
        self.content.replace_range(range.clone(), text);
        if self.content.is_empty() {
            self.lines.clear();
        }
        self.marked_range = (!text.is_empty()).then(|| range.start..range.start + text.len());
        // IME selection coordinates are relative to the inserted text.
        let in_text = |utf16: usize| {
            let mut count = 0;
            for (i, c) in text.char_indices() {
                if count >= utf16 {
                    return i;
                }
                count += c.len_utf16();
            }
            text.len()
        };
        self.selected_range = new_selected_range_utf16
            .map(|s| {
                let start = in_text(s.start);
                let end = in_text(s.end).max(start);
                range.start + start..range.start + end
            })
            .unwrap_or(range.start + text.len()..range.start + text.len());
        self.selection_reversed = false;
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start = self.position_for_index(range.start)?;
        let end = self.position_for_index(range.end)?;
        let end = if end.y > start.y {
            point(start.x, start.y)
        } else {
            end
        };
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end.x, end.y + self.line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        if range.is_empty() {
            return Vec::new();
        }
        let (Some(start), Some(end)) = (
            self.position_for_index(range.start),
            self.position_for_index(range.end),
        ) else {
            return Vec::new();
        };
        selection_rows(bounds, start, end, self.line_height)
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.utf8_to_utf16(self.index_for_point(position)))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let range = self.range_from_utf16(&range_utf16);
        self.selected_range = range.start.min(range.end)..range.start.max(range.end);
        self.selection_reversed = false;
        self.reveal_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.enabled
    }
}

fn selection_rows(
    bounds: Bounds<Pixels>,
    start: Point<Pixels>,
    end: Point<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    let row = |y: Pixels, from: Pixels, to: Pixels| {
        Bounds::from_corners(
            bounds.origin + point(from, y),
            bounds.origin + point(to, y + line_height),
        )
    };
    if start.y >= end.y {
        return vec![row(start.y, start.x.min(end.x), start.x.max(end.x))];
    }
    let mut rows = vec![row(start.y, start.x, bounds.size.width)];
    let mut y = start.y + line_height;
    while y < end.y {
        rows.push(row(y, px(0.), bounds.size.width));
        y += line_height;
    }
    rows.push(row(end.y, px(0.), end.x));
    rows
}

/// The text itself: shapes the content at the field's width, paints the
/// selection, the composition underline and the caret, and registers the
/// platform input handler.
struct TextAreaElement {
    area: Entity<TextArea>,
    placeholder_color: Hsla,
    caret_color: Hsla,
}

struct Prepaint {
    lines: Vec<ShapedLine>,
    is_placeholder: bool,
    line_height: Pixels,
    scroll_top: Pixels,
    quads: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
    hitbox: Hitbox,
}

/// The height of shaped lines: each at least one line tall.
fn text_height(lines: &[ShapedLine], line_height: Pixels) -> Pixels {
    lines.last().map_or(line_height, |l| {
        l.top + l.line.size(line_height).height.max(line_height)
    })
}

/// The scroll that keeps `caret` (its top, in the text) in a viewport of
/// `viewport` over text `height` tall, starting from `scroll_top`.
fn scroll_to_reveal(
    scroll_top: Pixels,
    caret: Option<Pixels>,
    line_height: Pixels,
    viewport: Pixels,
    height: Pixels,
) -> Pixels {
    let mut top = scroll_top;
    if let Some(caret) = caret {
        if caret < top {
            top = caret;
        } else if caret + line_height > top + viewport {
            top = caret + line_height - viewport;
        }
    }
    top.min((height - viewport).max(px(0.))).max(px(0.))
}

/// The text to shape and its runs: the content (or the placeholder) with the
/// composition underlined.
fn display_runs(
    area: &TextArea,
    style: &gpui::TextStyle,
    placeholder_color: Hsla,
) -> (String, Vec<TextRun>) {
    let (text, color) = if area.content.is_empty() {
        (area.placeholder.to_string(), placeholder_color)
    } else {
        (area.content.clone(), style.color)
    };
    let run = |len: usize, underline: bool| TextRun {
        len,
        font: style.font(),
        color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: None,
    };
    let runs = match (&area.marked_range, area.content.is_empty()) {
        (Some(marked), false) => {
            let start = marked.start.min(text.len());
            let end = marked.end.clamp(start, text.len());
            [
                run(start, false),
                run(end - start, true),
                run(text.len() - end, false),
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect()
        }
        _ => vec![run(text.len(), false)],
    };
    (text, runs)
}

/// Shapes `text` wrapped at `width`; each hard line with its start and top.
fn shape(
    text: &str,
    runs: &[TextRun],
    font_size: Pixels,
    line_height: Pixels,
    width: Option<Pixels>,
    window: &Window,
) -> Vec<ShapedLine> {
    let shaped = window
        .text_system()
        .shape_text(
            SharedString::from(text.to_owned()),
            font_size,
            runs,
            width,
            None,
        )
        .unwrap_or_default();
    let mut start = 0;
    let mut top = px(0.);
    shaped
        .into_iter()
        .map(|line| {
            let shaped = ShapedLine { start, line, top };
            start += shaped.line.len() + 1;
            top += shaped.line.size(line_height).height.max(line_height);
            shaped
        })
        .collect()
}

impl Element for TextAreaElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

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
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let area = self.area.read(cx);
        let text_style = window.text_style();
        let (text, runs) = display_runs(area, &text_style, self.placeholder_color);
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let min_height = line_height * area.min_lines as f32;
        let max_height = area.max_lines.map(|lines| line_height * lines as f32);
        let layout = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let lines = shape(&text, &runs, font_size, line_height, width, window);
            let mut height = text_height(&lines, line_height).max(min_height);
            if let Some(max_height) = max_height {
                height = height.min(max_height);
            }
            size(width.unwrap_or(px(0.)), height)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let area = self.area.read(cx);
        let text_style = window.text_style();
        let (text, runs) = display_runs(area, &text_style, self.placeholder_color);
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let lines = shape(
            &text,
            &runs,
            font_size,
            line_height,
            Some(bounds.size.width),
            window,
        );
        let caret_offset = if area.content.is_empty() {
            0
        } else {
            area.cursor()
        };
        let unscrolled = |offset: usize| -> Point<Pixels> {
            let Some(shaped) = lines.iter().rev().find(|l| l.start <= offset) else {
                return point(px(0.), px(0.));
            };
            shaped
                .line
                .position_for_index(offset - shaped.start, line_height)
                .map_or(point(px(0.), shaped.top), |p| point(p.x, p.y + shaped.top))
        };
        let scroll_top = scroll_to_reveal(
            area.scroll_top,
            area.reveal_caret.then(|| unscrolled(caret_offset).y),
            line_height,
            bounds.size.height,
            text_height(&lines, line_height),
        );
        let position = |offset: usize| {
            let at = unscrolled(offset);
            point(at.x, at.y - scroll_top)
        };
        let mut quads = Vec::new();
        let mut caret = None;
        let selection = area.selected_range.clone();
        if area.content.is_empty() || selection.is_empty() {
            let at = position(caret_offset);
            caret = Some(fill(
                Bounds::new(bounds.origin + at, size(px(1.5), line_height)),
                self.caret_color,
            ));
        } else {
            let mut highlight = self.caret_color;
            highlight.a = 0.25;
            let (start, end) = (position(selection.start), position(selection.end));
            for rect in selection_rows(bounds, start, end, line_height) {
                quads.push(fill(rect, highlight));
            }
        }
        let is_placeholder = area.content.is_empty();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        Prepaint {
            lines,
            is_placeholder,
            line_height,
            scroll_top,
            quads,
            caret,
            hitbox,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus, enabled, native_dirty) = {
            let area = self.area.read(cx);
            (area.focus_handle.clone(), area.enabled, area.native_dirty)
        };
        if native_dirty {
            window.notify_text_input_changed(&focus);
        }
        if enabled {
            edit_menu::ensure_text_input_responder(window);
            if focus.is_focused(window) {
                edit_menu::set_focused_input(self.area.entity_id(), false);
            } else {
                edit_menu::clear_focused_input(self.area.entity_id());
            }
            window.handle_input(
                &focus,
                ElementInputHandler::new(bounds, self.area.clone()),
                cx,
            );
            let hitbox = prepaint.hitbox.clone();
            let entity = self.area.clone();
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.phase == TouchPhase::Started
                    && !window.default_prevented()
                    && hitbox.is_hovered(window)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    let position = event.position;
                    entity.update(cx, |area, cx| area.on_long_press(position, window, cx));
                }
            });
        }
        let scroll_top = prepaint.scroll_top;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in prepaint.quads.drain(..) {
                window.paint_quad(quad);
            }
            for shaped in &prepaint.lines {
                shaped
                    .line
                    .paint(
                        bounds.origin + point(px(0.), shaped.top - scroll_top),
                        prepaint.line_height,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    )
                    .ok();
            }
            if focus.is_focused(window) {
                if let Some(caret) = prepaint.caret.take() {
                    window.paint_quad(caret);
                }
            }
        });
        let lines = if prepaint.is_placeholder {
            prepaint.lines.clear();
            Vec::new()
        } else {
            std::mem::take(&mut prepaint.lines)
        };
        let line_height = prepaint.line_height;
        self.area.update(cx, |area, _| {
            area.lines = lines;
            area.bounds = Some(bounds);
            area.line_height = line_height;
            area.scroll_top = scroll_top;
            area.reveal_caret = false;
            area.native_dirty = false;
        });
    }
}

impl Render for TextArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .w_full()
            .child(TextAreaElement {
                area: cx.entity(),
                placeholder_color: self.placeholder_color.unwrap_or(p.t400),
                caret_color: p.primary,
            })
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn keyboard_paste_replaces_selection_and_preserves_lines(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| TextAreaHost(TextArea::build(cx)));
        let area = host.read_with(cx, |host, _| host.0.clone());
        area.update_in(cx, |area, window, cx| {
            area.set_content("前😀後", cx);
            area.set_selected_text_range(1..3, window, cx);
            for text in ["https://x.com/example", "\n次の行\r\n"] {
                area.replace_text_in_range(None, edit_menu::paste_for_insertion(text), window, cx);
            }
            assert_eq!(area.content(), "前https://x.com/example\n次の行\r\n後");
        });
    }

    #[gpui::test]
    fn typing_composing_and_deleting_edit_the_text(cx: &mut TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (area, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            TextAreaHost(area)
        });
        let area = area.read_with(cx, |host, _| host.0.clone());
        let reported = Rc::new(std::cell::RefCell::new(String::new()));
        area.update(cx, |area, _| {
            let reported = reported.clone();
            area.set_on_change(move |text, _, _| *reported.borrow_mut() = text.to_owned());
        });
        area.update_in(cx, |area, window, cx| {
            area.replace_text_in_range(None, "{\n  \"a\": 1", window, cx);
            area.replace_and_mark_text_in_range(None, "ｋ", Some(1..1), window, cx);
            area.replace_and_mark_text_in_range(None, "き", Some(1..1), window, cx);
            area.unmark_text(window, cx);
            area.replace_text_in_range(None, "\n}", window, cx);
        });
        area.read_with(cx, |area, _| {
            assert_eq!(area.content(), "{\n  \"a\": 1き\n}");
        });
        assert_eq!(*reported.borrow(), "{\n  \"a\": 1き\n}");
        area.update_in(cx, |area, window, cx| {
            area.backspace(&Backspace, window, cx);
            area.backspace(&Backspace, window, cx);
            area.backspace(&Backspace, window, cx);
            area.set_enabled(false);
            area.replace_text_in_range(None, "x", window, cx);
        });
        area.read_with(cx, |area, _| assert_eq!(area.content(), "{\n  \"a\": 1"));
    }

    #[gpui::test]
    fn a_field_with_a_line_limit_stops_growing_and_keeps_the_caret_in_view(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            area.update(cx, |area, _| area.set_max_lines(5));
            TextAreaHost(area)
        });
        let area = host.read_with(cx, |host, _| host.0.clone());
        let height = |cx: &mut gpui::VisualTestContext| {
            let host = host.clone();
            cx.draw(point(px(0.), px(0.)), size(px(300.), px(800.)), |_, _| {
                div().w(px(300.)).child(host)
            });
            area.read_with(cx, |area, _| {
                (
                    area.bounds.unwrap().size.height,
                    area.line_height,
                    area.scroll_top,
                )
            })
        };
        area.update(cx, |area, cx| area.set_content("one\ntwo", cx));
        let (two, line, scroll) = height(cx);
        assert!((f32::from(two) - f32::from(line * 2.)).abs() < 0.01);
        assert_eq!(scroll, px(0.));
        area.update(cx, |area, cx| {
            area.set_content("1\n2\n3\n4\n5\n6\n7\n8", cx)
        });
        let (full, line, scroll) = height(cx);
        let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 0.01;
        assert!(close(full, line * 5.), "five lines, then it scrolls");
        assert!(
            close(scroll, line * 3.),
            "the caret at the end stays in view"
        );
        area.update(cx, |area, cx| {
            area.set_content_and_caret("1\n2\n3\n4\n5\n6\n7\n8", 0, cx)
        });
        let (_, _, scroll) = height(cx);
        assert_eq!(
            scroll,
            px(0.),
            "a caret moved to the start brings the start back"
        );
        area.read_with(cx, |area, _| assert_eq!(area.selected_range(), 0..0));
    }

    #[test]
    fn revealing_the_caret_scrolls_the_least() {
        let line = px(20.);
        let reveal = |top: f32, caret: Option<f32>| {
            scroll_to_reveal(px(top), caret.map(px), line, px(100.), px(200.))
        };
        assert_eq!(reveal(0., Some(40.)), px(0.));
        assert_eq!(reveal(0., Some(120.)), px(40.));
        assert_eq!(reveal(60., Some(20.)), px(20.));
        assert_eq!(reveal(150., None), px(100.), "never past the end");
    }

    #[gpui::test]
    fn tapping_focuses_the_field_and_exposes_the_uikit_text_input_contract(
        cx: &mut TestAppContext,
    ) {
        use gpui::{TouchEvent, TouchId, TouchPhase};

        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            area.update(cx, |area, _| area.set_placeholder("Ask anything..."));
            TextAreaHost(area)
        });
        let area = host.read_with(cx, |host, _| host.0.clone());
        cx.run_until_parked();

        let center = area.read_with(cx, |area, _| area.bounds.unwrap().center());
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: center,
                predicted_position: None,
                force: None,
            });
        }

        area.update_in(cx, |area, window, cx| {
            assert!(area.focus_handle().is_focused(window));
            assert!(area.accepts_text_input(window, cx));
            assert_eq!(area.text_length_utf16(window, cx), Some(0));
            assert_eq!(
                area.selected_range(),
                0..0,
                "tapping over a placeholder never selects an offset into the placeholder"
            );

            // Typing directly into the tapped empty field (including IME composition)
            // must insert at 0..0 rather than panicking against a placeholder offset.
            area.replace_text_in_range(None, "a", window, cx);
            assert_eq!(area.content(), "a");
            area.replace_and_mark_text_in_range(None, "き", Some(1..1), window, cx);
            assert_eq!(area.content(), "aき");
            let bounds = area.bounds.unwrap();
            assert!(area.bounds_for_range(2..2, bounds, window, cx).is_some());
            area.unmark_text(window, cx);

            area.set_content("a😀き\n二行目", cx);
        });
        cx.run_until_parked();

        area.update_in(cx, |area, window, cx| {
            // "a" (1) + "😀" (2) + "き" (1) + "\n" (1) + "二行目" (3) = 8 UTF-16 code units.
            assert_eq!(area.text_length_utf16(window, cx), Some(8));

            area.set_selected_text_range(1..3, window, cx);
            assert_eq!(&area.content()[area.selected_range()], "😀");
            assert_eq!(
                area.selected_text_range(false, window, cx).unwrap().range,
                1..3
            );

            area.set_selected_text_range(3..4, window, cx);
            assert_eq!(&area.content()[area.selected_range()], "き");

            let bounds = area.bounds.unwrap();
            let single_line = area.selection_bounds_for_range(0..4, bounds, window, cx);
            assert_eq!(single_line.len(), 1);
            let multi_line = area.selection_bounds_for_range(0..8, bounds, window, cx);
            assert!(multi_line.len() >= 2);

            area.set_enabled(false);
            assert!(!area.accepts_text_input(window, cx));
        });
    }

    #[gpui::test]
    fn tapping_before_repaint_after_content_shrinks_clamps_to_a_utf8_boundary(
        cx: &mut TestAppContext,
    ) {
        use gpui::{TouchEvent, TouchId, TouchPhase};

        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            area.update(cx, |area, cx| {
                area.set_content("long ASCII content before shrink", cx);
            });
            TextAreaHost(area)
        });
        let area = host.read_with(cx, |host, _| host.0.clone());
        cx.run_until_parked();

        // Replace with a single 3-byte character and tap near the right edge
        // before the next frame reshapes `area.lines`.
        let far_right = area.read_with(cx, |area, _| {
            let bounds = area.bounds.unwrap();
            point(bounds.right() - px(4.), bounds.center().y)
        });
        area.update(cx, |area, cx| area.set_content("き", cx));
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(2),
                phase,
                position: far_right,
                predicted_position: None,
                force: None,
            });
        }
        area.update_in(cx, |area, window, cx| {
            let selected = area.selected_range();
            assert!(selected.end <= area.content().len());
            assert!(area.content().is_char_boundary(selected.start));
            area.replace_text_in_range(None, "!", window, cx);
            assert_eq!(area.content(), "き!");
        });
    }

    #[gpui::test]
    fn on_change_can_read_and_update_the_same_text_area_without_reentrancy_panic(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::theme::Theme::install_for_tests);
        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            let weak = area.downgrade();
            area.update(cx, |area, cx| {
                area.set_content("Title", cx);
                area.set_on_change(move |content, _, cx| {
                    if content.contains('\n') {
                        let stripped = content.replace('\n', "");
                        weak.update(cx, |area, cx| area.set_content(stripped, cx))
                            .unwrap();
                    }
                });
            });
            TextAreaHost(area)
        });
        let area = host.read_with(cx, |host, _| host.0.clone());
        cx.run_until_parked();

        area.update_in(cx, |area, window, cx| {
            area.replace_text_in_range(None, "\n", window, cx);
        });
        area.read_with(cx, |area, _| assert_eq!(area.content(), "Title"));
    }

    // This test drives the menu recorded by edit_menu::non_ios.
    #[cfg(not(target_os = "ios"))]
    #[gpui::test]
    fn second_tap_on_focused_caret_presents_edit_menu_for_paste_and_select_all(
        cx: &mut TestAppContext,
    ) {
        use gpui::{TouchEvent, TouchId};

        cx.update(crate::theme::Theme::install_for_tests);
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("pasted line".into())));

        let (host, cx) = cx.add_window_view(|_, cx| {
            let area = TextArea::build(cx);
            area.update(cx, |area, _| area.set_placeholder("Ask anything..."));
            TextAreaHost(area)
        });
        let area = host.read_with(cx, |host, _| host.0.clone());
        cx.run_until_parked();

        let pt = area.read_with(cx, |area, _| {
            let b = area.bounds.unwrap();
            point(b.left() + px(8.), b.center().y)
        });
        // First tap focuses.
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: pt,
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
                position: pt,
                predicted_position: None,
                force: None,
            });
        }
        let spec = edit_menu::active_spec_for_tests().expect("edit menu presented");
        assert!(spec.can_paste);
        assert!(edit_menu::trigger_for_tests(EditAction::Paste));
        cx.run_until_parked();
        area.read_with(cx, |area, _| assert_eq!(area.content(), "pasted line"));

        // Re-open menu and trigger Select All -> Cut.
        area.update_in(cx, |area, window, cx| area.open_edit_menu(window, cx));
        let spec = edit_menu::active_spec_for_tests().expect("edit menu presented");
        assert!(spec.can_select_all);
        assert!(edit_menu::trigger_for_tests(EditAction::SelectAll));
        cx.run_until_parked();
        let spec = edit_menu::active_spec_for_tests().expect("re-presented with Cut/Copy");
        assert!(spec.can_cut && spec.can_copy);
        assert!(edit_menu::trigger_for_tests(EditAction::Cut));
        cx.run_until_parked();
        area.read_with(cx, |area, _| assert_eq!(area.content(), ""));
    }

    struct TextAreaHost(Entity<TextArea>);

    impl Render for TextAreaHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(300.)).child(self.0.clone())
        }
    }
}
