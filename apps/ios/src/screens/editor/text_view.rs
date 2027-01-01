//! The editable text of an open file: the code layout draws line numbers and
//! change bars in a gutter and highlighted monospaced text that does not wrap;
//! the prose layout wraps proportional text to the width. Both edit in place
//! through the platform's text input (`EntityInputHandler`), over the
//! document's `TextBuffer` (character indices; the platform counts UTF-16).
use super::document::Document;
use crate::bridge::edit_menu::{self, EditAction, EditMenuSpec};
use crate::services::diff::{self};
use crate::theme::{ThemeExt, FAMILY, MONO_FAMILY};
use crate::ui::code_palette::CodePalette;
use gpui::{
    fill, font, point, px, relative, rgb, rgba, size, App, Bounds, ClipboardItem, Context,
    DispatchPhase, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, GlobalElementId, HitboxBehavior, Hsla, InspectorElementId, LayoutId,
    LongPressEvent, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Style,
    TextAlign, TextRun, TouchPhase, UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use std::ops::Range;

/// `.cl .n` 40pt right-aligned with 10pt padding; the bar at 40, the text at 52.
const NUMBER_RIGHT: f32 = 30.;
const BAR_X: f32 = 40.;
const TEXT_X: f32 = 52.;
const TOP_INSET: f32 = 10.;
const BOTTOM_INSET: f32 = 40.;
const PROSE_INSET: f32 = 16.;
/// Highlighting is skipped above this size to keep typing responsive (the desktop's safe mode).
const HIGHLIGHT_LIMIT: usize = 200_000;

/// Character index of a UTF-16 offset of `text`.
pub fn char_from_utf16(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.chars().enumerate() {
        if units >= utf16 {
            return index;
        }
        units += c.len_utf16();
    }
    text.chars().count()
}

/// UTF-16 offset of a character index of `text`.
pub fn utf16_from_char(text: &str, chars: usize) -> usize {
    text.chars().take(chars).map(char::len_utf16).sum()
}

/// Byte offset of a character index of `text`.
pub fn byte_from_char(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(b, _)| b)
}

/// Case-insensitive occurrences of `query` per line, as (line, byte range).
pub fn find_matches(text: &str, query: &str) -> Vec<(usize, Range<usize>)> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let mut matches = Vec::new();
    for (number, line) in text.split('\n').enumerate() {
        let haystack = line.to_lowercase();
        // Lowercasing can change lengths outside ASCII; such lines are matched exactly instead.
        let (haystack, needle) = if haystack.len() == line.len() {
            (haystack, needle.clone())
        } else {
            (line.to_owned(), query.to_owned())
        };
        let mut from = 0;
        while let Some(found) = haystack[from..].find(&needle) {
            let start = from + found;
            matches.push((number, start..start + needle.len()));
            from = start + needle.len().max(1);
            if from > haystack.len() {
                break;
            }
        }
    }
    matches
}

/// `3/7` while there is a query; `0/0` without matches.
pub fn find_counter(index: usize, count: usize, query: &str) -> String {
    if query.is_empty() {
        String::new()
    } else if count == 0 {
        "0/0".into()
    } else {
        format!("{}/{count}", index % count + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    /// Line numbers, change bars, monospaced and unwrapped.
    Code,
    /// Proportional and wrapped to the width.
    Prose,
}

struct LineLayout {
    start_char: usize,
    text: String,
    y: Pixels,
    shaped: WrappedLine,
}

struct Shaped {
    key: (u64, usize, i32),
    lines: Vec<LineLayout>,
    width: Pixels,
    height: Pixels,
}

impl Shaped {
    /// The line holding character `index`.
    fn line_of(&self, index: usize) -> Option<&LineLayout> {
        let position = self.lines.partition_point(|l| l.start_char <= index);
        self.lines.get(position.checked_sub(1)?)
    }

    /// Where character `index` sits, relative to the text's origin.
    fn position_of(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        let line = self.line_of(index)?;
        let byte = byte_from_char(&line.text, index - line.start_char);
        let local = line.shaped.position_for_index(byte, line_height)?;
        Some(point(local.x, line.y + local.y))
    }
}

pub struct TextView {
    document: Entity<Document>,
    focus: FocusHandle,
    layout: Layout,
    path: String,
    font_size: f32,
    pub scroll: ScrollHandle,
    /// A search result's 1-based line, revealed once.
    pub focus_line: Option<usize>,
    revealed: bool,
    pub find_query: String,
    pub current_match: usize,
    marked: Option<Range<usize>>,
    shaped: Option<Shaped>,
    bounds: Option<Bounds<Pixels>>,
}

impl TextView {
    pub fn new(
        document: Entity<Document>,
        layout: Layout,
        font_size: f32,
        focus_line: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&document, |_, _, cx| cx.notify()).detach();
        let path = document.read(cx).location.path.clone();
        Self {
            document,
            focus: cx.focus_handle(),
            layout,
            path,
            font_size,
            scroll: ScrollHandle::new(),
            focus_line,
            revealed: false,
            find_query: String::new(),
            current_match: 0,
            marked: None,
            shaped: None,
            bounds: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn text(&self, cx: &App) -> String {
        self.document.read(cx).text()
    }

    fn line_height(&self, cx: &App) -> Pixels {
        px((self.font_size * self.document.read(cx).line_height).round())
    }

    pub fn match_count(&self, cx: &App) -> usize {
        find_matches(&self.text(cx), &self.find_query).len()
    }

    /// Scrolls the current find match into view.
    pub fn reveal_match(&mut self, cx: &mut Context<Self>) {
        let matches = find_matches(&self.text(cx), &self.find_query);
        if matches.is_empty() {
            return;
        }
        let (line, _) = matches[self.current_match % matches.len()];
        self.scroll_to_line(line, cx);
        cx.notify();
    }

    fn scroll_to_line(&self, line: usize, cx: &App) {
        let Some(shaped) = &self.shaped else { return };
        let Some(layout) = shaped.lines.get(line) else {
            return;
        };
        let viewport = self
            .bounds
            .map_or(px(400.), |b| b.size.height.min(px(800.)));
        let target = (layout.y - viewport / 2.).max(px(0.));
        let _ = cx;
        self.scroll.set_offset(point(px(0.), -target));
    }

    fn selection(&self, cx: &App) -> Range<usize> {
        self.document
            .read(cx)
            .state
            .as_ref()
            .map_or(0..0, |s| s.buffer.selection().range())
    }

    fn text_origin(&self) -> Point<Pixels> {
        match self.layout {
            Layout::Code => point(px(TEXT_X), px(TOP_INSET)),
            Layout::Prose => point(px(PROSE_INSET), px(TOP_INSET)),
        }
    }

    /// Shapes every line once per text revision and width.
    fn shape(&mut self, wrap: Option<Pixels>, window: &mut Window, cx: &mut App) {
        let document = self.document.read(cx);
        let revision = document.state.as_ref().map_or(0, |s| s.buffer.revision())
            ^ (document.external_revision << 40);
        let key = (
            revision,
            wrap.map_or(0, |w| f32::from(w) as usize),
            (self.font_size * 10.) as i32,
        );
        if self.shaped.as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        let text = document.text();
        let line_height = self.line_height(cx);
        let code = CodePalette::current(cx);
        let fg = cx.palette().fg;
        let family = match self.layout {
            Layout::Code => MONO_FAMILY,
            Layout::Prose => FAMILY,
        };
        let highlight = self.layout == Layout::Code && text.len() <= HIGHLIGHT_LIMIT;
        let mut lines = Vec::new();
        let (mut y, mut width, mut start_char) = (px(0.), px(0.), 0usize);
        for line in text.split('\n') {
            let runs: Vec<TextRun> = if highlight && !line.is_empty() {
                diff::tokenize(line, &self.path)
                    .into_iter()
                    .map(|token| run(token.range.len(), family, code.syntax(token.kind)))
                    .collect()
            } else {
                vec![run(line.len(), family, fg)]
            };
            let shaped = window
                .text_system()
                .shape_text(
                    SharedString::from(line.to_owned()),
                    px(self.font_size),
                    &runs,
                    wrap,
                    None,
                )
                .ok()
                .and_then(|mut lines| lines.pop())
                .expect("one line shapes into one wrapped line");
            let line_size = shaped.size(line_height);
            lines.push(LineLayout {
                start_char,
                text: line.to_owned(),
                y,
                shaped,
            });
            y += line_size.height;
            width = width.max(line_size.width);
            start_char += line.chars().count() + 1;
        }
        self.shaped = Some(Shaped {
            key,
            lines,
            width,
            height: y,
        });
    }

    /// Where character `index` sits, relative to the text's origin.
    fn position_of(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        self.shaped.as_ref()?.position_of(index, line_height)
    }

    /// The character at a window position.
    fn index_at(&self, position: Point<Pixels>, line_height: Pixels) -> Option<usize> {
        let bounds = self.bounds?;
        let shaped = self.shaped.as_ref()?;
        let local = position - bounds.origin - self.text_origin();
        let row = shaped
            .lines
            .partition_point(|l| l.y <= local.y)
            .saturating_sub(1);
        let line = shaped.lines.get(row)?;
        let inner = point(local.x.max(px(0.)), (local.y - line.y).max(px(0.)));
        let byte = match line.shaped.closest_index_for_position(inner, line_height) {
            Ok(byte) | Err(byte) => byte.min(line.text.len()),
        };
        Some(line.start_char + line.text[..byte].chars().count())
    }

    fn tap(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let was_focused = self.focus.is_focused(window);
        let old_selection = self.selection(cx);
        let line_height = self.line_height(cx);
        let index = self.index_at(position, line_height);
        let editable = self.document.read(cx).is_editable();
        if editable {
            edit_menu::ensure_text_input_responder(window);
            window.focus(&self.focus, cx);
            if self.focus.is_focused(window) {
                edit_menu::set_focused_input(cx.entity_id(), false);
                window.request_virtual_keyboard();
            }
        }
        if let Some(index) = index {
            let tapped_selection = !old_selection.is_empty() && old_selection.contains(&index);
            let tapped_focused_caret =
                was_focused && old_selection.is_empty() && index == old_selection.end;
            if editable && was_focused && (tapped_selection || tapped_focused_caret) {
                self.open_edit_menu(position, window, cx);
                return;
            }
            edit_menu::dismiss(window);
            self.marked = None;
            self.document.update(cx, |d, cx| d.select(index..index, cx));
        }
        cx.notify();
    }

    fn long_press(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.line_height(cx);
        let selection = self.selection(cx);
        if let Some(index) = self.index_at(position, line_height) {
            if selection.is_empty() || !selection.contains(&index) {
                self.marked = None;
                self.document.update(cx, |d, cx| d.select(index..index, cx));
            }
        }
        if self.document.read(cx).is_editable() {
            edit_menu::ensure_text_input_responder(window);
            window.focus(&self.focus, cx);
            if self.focus.is_focused(window) {
                edit_menu::set_focused_input(cx.entity_id(), false);
                window.request_virtual_keyboard();
            }
        }
        self.open_edit_menu(position, window, cx);
        cx.notify();
    }

    fn open_edit_menu(
        &mut self,
        fallback_point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editable = self.document.read(cx).is_editable();
        let text = self.text(cx);
        let char_len = text.chars().count();
        let selection = self.selection(cx);
        let line_height = self.line_height(cx);
        let target = self
            .bounds
            .and_then(|b| {
                let at = self.position_of(selection.start, line_height)?;
                Some(Bounds::new(
                    b.origin + self.text_origin() + at,
                    size(px(4.), line_height),
                ))
            })
            .unwrap_or_else(|| Bounds::new(fallback_point, size(px(4.), line_height)));
        let spec = EditMenuSpec {
            target,
            can_cut: editable && !selection.is_empty(),
            can_copy: !selection.is_empty(),
            can_paste: editable && edit_menu::clipboard_has_text(cx),
            can_select_all: char_len > 0 && selection != (0..char_len),
        };
        let weak = cx.entity().downgrade();
        edit_menu::present(spec, window, cx, move |action, window, cx| {
            weak.update(cx, |this, cx| {
                let text = this.text(cx);
                let sel = this.selection(cx);
                let slice = || -> String {
                    text.chars()
                        .skip(sel.start)
                        .take(sel.end.saturating_sub(sel.start))
                        .collect()
                };
                match action {
                    EditAction::Copy => {
                        if !sel.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(slice()));
                        }
                    }
                    EditAction::Cut => {
                        if editable && !sel.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(slice()));
                            this.document.update(cx, |d, cx| d.edit(sel, "", cx));
                            window.notify_text_input_changed(&this.focus);
                            cx.notify();
                        }
                    }
                    EditAction::Paste => {
                        if editable {
                            if let Some(pasted) = edit_menu::read_clipboard_text(cx) {
                                this.marked = None;
                                this.document.update(cx, |d, cx| d.edit(sel, &pasted, cx));
                                window.notify_text_input_changed(&this.focus);
                                cx.notify();
                            }
                        }
                    }
                    EditAction::SelectAll => {
                        let total = text.chars().count();
                        this.document.update(cx, |d, cx| d.select(0..total, cx));
                        window.notify_text_selection_changed(&this.focus);
                        cx.notify();
                        let weak = cx.entity().downgrade();
                        window.defer(cx, move |window, cx| {
                            weak.update(cx, |this, cx| {
                                this.open_edit_menu(fallback_point, window, cx)
                            })
                            .ok();
                        });
                    }
                }
            })
            .ok();
        });
    }

    /// Hardware keys on the development window (the phone's keyboard edits through the input handler).
    pub fn key(&mut self, key: &str, cx: &mut Context<Self>) {
        let selection = self.selection(cx);
        match key {
            "backspace" => {
                let range = if selection.is_empty() {
                    selection.start.saturating_sub(1)..selection.start
                } else {
                    selection
                };
                self.document.update(cx, |d, cx| d.edit(range, "", cx));
            }
            "enter" => self
                .document
                .update(cx, |d, cx| d.edit(selection, "\n", cx)),
            _ => {}
        }
    }

    pub fn element(view: Entity<TextView>) -> TextElement {
        TextElement { view }
    }
}

fn run(len: usize, family: &'static str, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: font(family),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

impl EntityInputHandler for TextView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.text(cx);
        let (start, end) = (
            char_from_utf16(&text, range.start),
            char_from_utf16(&text, range.end),
        );
        actual.replace(utf16_from_char(&text, start)..utf16_from_char(&text, end));
        Some(
            text.chars()
                .skip(start)
                .take(end.saturating_sub(start))
                .collect(),
        )
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let text = self.text(cx);
        let range = self.selection(cx);
        Some(UTF16Selection {
            range: utf16_from_char(&text, range.start)..utf16_from_char(&text, range.end),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<Range<usize>> {
        let text = self.text(cx);
        self.marked
            .as_ref()
            .map(|r| utf16_from_char(&text, r.start)..utf16_from_char(&text, r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.text(cx);
        let range = range
            .map(|r| char_from_utf16(&text, r.start)..char_from_utf16(&text, r.end))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selection(cx));
        self.marked = None;
        self.document
            .update(cx, |d, cx| d.edit(range, new_text, cx));
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.text(cx);
        let range = range
            .map(|r| char_from_utf16(&text, r.start)..char_from_utf16(&text, r.end))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selection(cx));
        let inserted = new_text.chars().count();
        self.document
            .update(cx, |d, cx| d.edit(range.clone(), new_text, cx));
        self.marked = (inserted > 0).then(|| range.start..range.start + inserted);
        if let Some(selected) = new_selected {
            let start = range.start + char_from_utf16(new_text, selected.start).min(inserted);
            let end = range.start + char_from_utf16(new_text, selected.end).min(inserted);
            self.document.update(cx, |d, cx| d.select(start..end, cx));
        }
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let text = self.text(cx);
        let line_height = self.line_height(cx);
        let start = char_from_utf16(&text, range.start);
        let at = self.position_of(start, line_height)?;
        let origin = self.bounds?.origin + self.text_origin() + at;
        Some(Bounds::new(origin, size(px(2.), line_height)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_height = self.line_height(cx);
        let index = self.index_at(point, line_height)?;
        Some(utf16_from_char(&self.text(cx), index))
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.text(cx);
        let range = char_from_utf16(&text, range.start)..char_from_utf16(&text, range.end);
        self.document.update(cx, |d, cx| d.select(range, cx));
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        Some(self.text(cx).encode_utf16().count())
    }
}

/// Draws a `TextView` and routes taps and the platform's text input to it.
pub struct TextElement {
    view: Entity<TextView>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let (layout, last_width) = {
            let view = self.view.read(cx);
            (view.layout, view.bounds.map(|b| b.size.width))
        };
        let wrap = match layout {
            Layout::Code => None,
            Layout::Prose => {
                let width = last_width.unwrap_or(window.viewport_size().width);
                Some((width - px(PROSE_INSET * 2.)).max(px(40.)))
            }
        };
        self.view
            .update(cx, |view, cx| view.shape(wrap, window, cx));
        let view = self.view.read(cx);
        let shaped = view.shaped.as_ref().expect("shaped above");
        let mut style = Style::default();
        style.size.height = (shaped.height + px(TOP_INSET + BOTTOM_INSET)).into();
        match layout {
            Layout::Code => {
                style.size.width = (shaped.width + px(TEXT_X + 10.)).into();
                style.min_size.width = relative(1.).into();
            }
            Layout::Prose => style.size.width = relative(1.).into(),
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Hitbox {
        self.view.update(cx, |view, _| view.bounds = Some(bounds));
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut gpui::Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self.view.read(cx);
        let document = view.document.read(cx);
        let editable = document.is_editable();
        let focus = view.focus.clone();
        if editable {
            edit_menu::ensure_text_input_responder(window);
            if focus.is_focused(window) {
                edit_menu::set_focused_input(self.view.entity_id(), false);
            } else {
                edit_menu::clear_focused_input(self.view.entity_id());
            }
            window.handle_input(
                &focus,
                ElementInputHandler::new(bounds, self.view.clone()),
                cx,
            );
        }
        let tap_view = self.view.clone();
        let target = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && target.is_hovered(window)
            {
                tap_view.update(cx, |view, cx| view.tap(event.position, window, cx));
            }
        });
        let press_view = self.view.clone();
        let press_target = hitbox.clone();
        window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.phase == TouchPhase::Started
                && !window.default_prevented()
                && press_target.is_hovered(window)
            {
                window.prevent_default();
                cx.stop_propagation();
                let position = event.position;
                press_view.update(cx, |view, cx| view.long_press(position, window, cx));
            }
        });

        let (
            layout,
            font_size,
            focus_line,
            revealed,
            find_query,
            current_match,
            marked,
            text_origin,
            document,
        ) = {
            let view = self.view.read(cx);
            (
                view.layout,
                view.font_size,
                view.focus_line,
                view.revealed,
                view.find_query.clone(),
                view.current_match,
                view.marked.clone(),
                view.text_origin(),
                view.document.clone(),
            )
        };
        let selection = self.view.read(cx).selection(cx);
        let line_height = self.view.read(cx).line_height(cx);
        let (text, changed) = {
            let document = document.read(cx);
            let changed = if layout == Layout::Code {
                document.changed_lines()
            } else {
                Default::default()
            };
            (document.text(), changed)
        };
        let p = cx.palette().clone();
        let origin = bounds.origin + text_origin;
        let visible = window.content_mask().bounds;
        let Some(shaped) = self.view.update(cx, |view, _| view.shaped.take()) else {
            return;
        };
        let is_visible = |y: Pixels, height: Pixels| {
            origin.y + y + height >= visible.top() && origin.y + y <= visible.bottom()
        };

        // The line a search result points at.
        if let Some(line) = focus_line.and_then(|l| shaped.lines.get(l.saturating_sub(1))) {
            let height = line.shaped.size(line_height).height;
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left(), origin.y + line.y),
                    size(bounds.size.width, height),
                ),
                rgba(0x0C6CBE14),
            ));
        }
        // Find matches, the current one stronger.
        let matches = find_matches(&text, &find_query);
        let current = (!matches.is_empty()).then(|| current_match % matches.len());
        for (index, (line_number, range)) in matches.iter().enumerate() {
            let Some(line) = shaped.lines.get(*line_number) else {
                continue;
            };
            if !is_visible(line.y, line_height) {
                continue;
            }
            let (Some(a), Some(b)) = (
                line.shaped.position_for_index(range.start, line_height),
                line.shaped.position_for_index(range.end, line_height),
            ) else {
                continue;
            };
            let color: Hsla = if Some(index) == current {
                rgba(0xF59E0B66).into()
            } else {
                rgba(0xF59E0B2E).into()
            };
            window.paint_quad(fill(
                Bounds::from_corners(
                    origin + point(a.x, line.y + a.y),
                    origin + point(b.x.max(a.x + px(2.)), line.y + a.y + line_height),
                ),
                color,
            ));
        }
        // The selection.
        if !selection.is_empty() {
            if let (Some(a), Some(b)) = (
                shaped.position_of(selection.start, line_height),
                shaped.position_of(selection.end, line_height),
            ) {
                let mut tint = p.primary;
                tint.a = 0.25;
                if a.y == b.y {
                    window.paint_quad(fill(
                        Bounds::from_corners(origin + a, origin + point(b.x, b.y + line_height)),
                        tint,
                    ));
                } else {
                    let right = shaped.width.max(bounds.size.width - text_origin.x);
                    window.paint_quad(fill(
                        Bounds::from_corners(origin + a, origin + point(right, a.y + line_height)),
                        tint,
                    ));
                    if b.y > a.y + line_height {
                        window.paint_quad(fill(
                            Bounds::from_corners(
                                origin + point(px(0.), a.y + line_height),
                                origin + point(right, b.y),
                            ),
                            tint,
                        ));
                    }
                    window.paint_quad(fill(
                        Bounds::from_corners(
                            origin + point(px(0.), b.y),
                            origin + point(b.x, b.y + line_height),
                        ),
                        tint,
                    ));
                }
            }
        }
        // The lines, and in the code layout the gutter.
        let bar: Hsla = rgb(0x16A34A).into();
        for (number, line) in shaped.lines.iter().enumerate() {
            let height = line.shaped.size(line_height).height;
            if !is_visible(line.y, height) {
                continue;
            }
            let _ = line.shaped.paint(
                origin + point(px(0.), line.y),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            if layout == Layout::Code {
                let label = SharedString::from((number + 1).to_string());
                let numeral = window.text_system().shape_line(
                    label.clone(),
                    px(font_size),
                    &[run(label.len(), MONO_FAMILY, p.t400)],
                    None,
                );
                let x = bounds.left() + px(NUMBER_RIGHT) - numeral.width();
                let _ = numeral.paint(
                    point(x, origin.y + line.y),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                if changed.contains(&(number + 1)) {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left() + px(BAR_X), origin.y + line.y),
                            size(px(2.), height),
                        ),
                        bar,
                    ));
                }
            }
        }
        // Text being composed, underlined; then the caret.
        if let Some(marked) = marked.clone() {
            if let (Some(a), Some(b)) = (
                shaped.position_of(marked.start, line_height),
                shaped.position_of(marked.end, line_height),
            ) {
                if a.y == b.y {
                    window.paint_underline(
                        origin + point(a.x, a.y + line_height - px(2.)),
                        b.x - a.x,
                        &UnderlineStyle {
                            color: Some(p.fg),
                            thickness: px(1.),
                            wavy: false,
                        },
                    );
                }
            }
        }
        if editable && focus.is_focused(window) && selection.is_empty() {
            if let Some(at) = shaped.position_of(selection.start, line_height) {
                window.paint_quad(fill(
                    Bounds::new(origin + at, size(px(2.), line_height)),
                    p.primary,
                ));
            }
        }
        // A search result's line comes into view once it has a layout.
        let reveal = focus_line.filter(|_| !revealed);
        if let Some(line) = reveal {
            self.view.update(cx, |view, cx| {
                view.shaped = Some(shaped);
                view.revealed = true;
                view.scroll_to_line(line.saturating_sub(1), cx);
            });
            window.refresh();
        } else {
            self.view.update(cx, |view, _| view.shaped = Some(shaped));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_map_to_characters() {
        let text = "a😀é\nb";
        assert_eq!(utf16_from_char(text, 2), 3);
        assert_eq!(char_from_utf16(text, 3), 2);
        assert_eq!(char_from_utf16(text, 99), text.chars().count());
        assert_eq!(byte_from_char(text, 2), 5);
        assert_eq!(byte_from_char(text, 99), text.len());
    }

    #[test]
    fn find_is_case_insensitive_and_counts_like_the_desktop() {
        let matches = find_matches("Todo: one\nno\ntodo todo", "TODO");
        assert_eq!(matches, [(0, 0..4), (2, 0..4), (2, 5..9)]);
        assert_eq!(find_counter(4, 3, "todo"), "2/3");
        assert_eq!(find_counter(0, 0, "x"), "0/0");
        assert_eq!(find_counter(0, 0, ""), "");
    }
}
