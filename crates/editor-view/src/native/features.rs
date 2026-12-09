//! Shared native feature lifecycle and host-owned document adapters.
use super::{rows::SourceRows, *};
use editor_native::{
    code_syntax::SyntaxMode,
    diagram::DiagramRow,
    features::EditorFeatures,
    gutter::{GutterConfig, GutterMode},
    slash::{SlashEvent, SlashKey},
};
use gpui::{anchored, deferred, point, Entity, ScrollHandle, Subscription, Task};
use parser::{folding::FoldLanguage, table_ui::TableSource};
use render_gpui::{
    bubble_menu::BubbleMenu,
    change_markers::{ChangeMarkerAction, ChangeMarkerHandler, ChangePeekFocus, ChangePeekView},
    diagram::{DiagramEvent, DiagramRenderQueue, DiagramView},
    table_ui::{TableDocument, TableEvent, TableView},
};
use std::{collections::BTreeSet, sync::Arc, time::Instant};

#[derive(PartialEq, Eq)]
struct RowProjection {
    body: usize,
    source: bool,
    read_only: bool,
    folds: u64,
    raw_tables: Vec<usize>,
    editing: Vec<usize>,
}

// With no folds, matching physical-line counts prove that the LF-based
// parser and engine line coordinates are identical. Unicode-only line breaks
// can make those counts differ; preserve the existing filtered path there.
fn can_use_contiguous_rows(
    derived: &EditorFeatures,
    parsed_count: usize,
    source: bool,
    read_only: bool,
    tables_empty: bool,
) -> bool {
    let gutter = derived.gutter();
    gutter.folded.is_empty()
        && gutter.source_lines == parsed_count
        && (source || derived.diagrams().blocks.is_empty())
        && (source || read_only || tables_empty)
}

pub(super) struct NativeFeatures {
    pub derived: EditorFeatures,
    pub mode: SyntaxMode,
    pub language: Option<String>,
    syntax_error: Option<String>,
    pub rows: SourceRows,
    revision: Option<u64>,
    projection_key: Option<RowProjection>,
    folds: u64,
    tables: BTreeMap<usize, Range<usize>>,
    pub table_views: BTreeMap<usize, Entity<TableView>>,
    table_subscriptions: BTreeMap<usize, Subscription>,
    raw_tables: BTreeSet<usize>,
    diagrams: BTreeMap<usize, (String, Entity<DiagramView>, Subscription)>,
    diagram_queue: Arc<DiagramRenderQueue>,
    pub gutter_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    dark: bool,
    applied_width: Option<f32>,
    bubble_selection_cache: Option<(
        (u64, usize, usize, bool),
        editor_native::bubble_menu::BubbleSelection,
    )>,
    bubble_snapshot: Option<(
        editor_native::bubble_menu::BubbleSelection,
        Option<scene::Rect>,
        bool,
    )>,
    pub bounds: Bounds<Pixels>,
    pub bubble: Option<Entity<BubbleMenu>>,
    slash_anchor: Option<scene::Rect>,
    slash_bounds: Option<scene::Rect>,
    bubble_subscription: Option<Subscription>,
    pub clock: Instant,
    timer: Option<Task<()>>,
    scroll: ScrollHandle,
    selected: Option<usize>,
    options_revision: u64,
    composing: bool,
    pub input_event: Option<SlashEvent>,
    pub peek_focus: ChangePeekFocus,
    pub change_kinds: Arc<BTreeMap<usize, editor_native::change_markers::LineChangeKind>>,
    pub row_bounds: Rc<RefCell<BTreeMap<usize, Bounds<Pixels>>>>,
    link_backgrounds: BTreeMap<(usize, usize), super::link_motion::LinkOpacity>,
}
impl NativeFeatures {
    pub fn new(cx: &mut App) -> Self {
        Self {
            derived: EditorFeatures::default(),
            mode: SyntaxMode::Prose,
            language: None,
            syntax_error: None,
            rows: SourceRows::default(),
            revision: None,
            projection_key: None,
            folds: 0,
            tables: BTreeMap::new(),
            table_views: BTreeMap::new(),
            table_subscriptions: BTreeMap::new(),
            raw_tables: BTreeSet::new(),
            diagrams: BTreeMap::new(),
            diagram_queue: Arc::new(DiagramRenderQueue::default()),
            gutter_bounds: Rc::default(),
            dark: false,
            applied_width: None,
            bubble_selection_cache: None,
            bubble_snapshot: None,
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(692.), px(720.))),
            bubble: None,
            slash_anchor: None,
            slash_bounds: None,
            bubble_subscription: None,
            clock: Instant::now(),
            timer: None,
            scroll: ScrollHandle::new(),
            selected: None,
            options_revision: 0,
            composing: false,
            input_event: None,
            peek_focus: ChangePeekFocus::new(cx),
            change_kinds: Arc::default(),
            row_bounds: Rc::default(),
            link_backgrounds: BTreeMap::new(),
        }
    }
    pub fn synchronize(
        &mut self,
        surface: &NativeEditorSurface,
        cache: &DocumentCache,
        body: usize,
        source: bool,
        read_only: bool,
    ) -> bool {
        let mut profile = profiling::Profile::new("derived");
        let revision = surface.doc_revision();
        let changed = self.revision != Some(revision);
        let folds = surface.session.folds.revision();
        let fold_changed = self.folds != folds;
        self.folds = folds;
        let result = if changed || fold_changed {
            self.derived.synchronize_parsed(
                surface,
                self.mode.clone(),
                cache.text(),
                cache.parsed(),
            )
        } else {
            self.derived.synchronize(surface, self.mode.clone())
        };
        self.syntax_error = result.err().map(|error| error.to_string());
        profile.step("shared_features");
        if changed {
            self.revision = Some(revision);
            self.change_kinds = surface.session.change_markers.line_kind_snapshot();
            self.tables.clear();
            let mut end = 0;
            for line in cache.parsed() {
                if line.line_range.start >= end
                    && matches!(line.line_kind, parser::LineKind::TableRow { .. })
                {
                    if let Some(table) = TableSource::at(cache.text(), line.line_range.start) {
                        end = table.range.end;
                        self.tables.insert(table.range.start, table.range);
                    }
                }
            }
        }
        profile.step("markers_tables");
        self.table_views
            .retain(|start, _| self.tables.contains_key(start));
        self.table_subscriptions
            .retain(|start, _| self.tables.contains_key(start));
        let cursor = surface.cursor_byte();
        self.raw_tables.retain(|start| {
            self.tables
                .get(start)
                .is_some_and(|range| range.start <= cursor && cursor <= range.end)
        });
        let selection = surface.selection_byte().unwrap_or(cursor..cursor);
        let editing = self
            .derived
            .diagrams()
            .blocks
            .iter()
            .filter(|block| block.is_editing(selection.start, selection.end))
            .map(|block| block.lines.start)
            .collect();
        let projection_key = RowProjection {
            body,
            source,
            read_only,
            folds,
            raw_tables: self.raw_tables.iter().copied().collect(),
            editing,
        };
        if !changed && self.projection_key.as_ref() == Some(&projection_key) {
            return fold_changed;
        }
        self.projection_key = Some(projection_key);
        let count = cache.line_count();
        let rows = if can_use_contiguous_rows(
            &self.derived,
            count,
            source,
            read_only,
            self.tables.is_empty(),
        ) {
            SourceRows::contiguous(body.min(count)..count)
        } else {
            cache
                .parsed()
                .iter()
                .enumerate()
                .skip(body)
                .filter_map(|(index, line)| {
                    if self.derived.row_is_hidden(index) {
                        return None;
                    }
                    if matches!(
                        self.derived.diagrams().row(
                            index,
                            selection.start,
                            selection.end,
                            false,
                            source
                        ),
                        DiagramRow::Hidden
                    ) {
                        return None;
                    }
                    if !source
                        && !read_only
                        && self.tables.iter().any(|(start, range)| {
                            !self.raw_tables.contains(start)
                                && range.start < line.line_range.start
                                && line.line_range.start < range.end
                        })
                    {
                        return None;
                    }
                    Some(index)
                })
                .collect::<SourceRows>()
        };
        profile.step("rows");
        let rows_changed = rows != self.rows;
        self.rows = rows;
        changed || fold_changed || rows_changed
    }
    pub(super) fn adopt_inline_edit(
        &mut self,
        surface: &NativeEditorSurface,
        source: text::SourceSnapshot,
        edit: Range<usize>,
        inserted: usize,
    ) {
        self.derived
            .adopt_inline_snapshot(surface, source, edit.clone(), inserted);
        self.revision = Some(surface.doc_revision());
        if surface.session.change_markers.base().is_some() {
            self.change_kinds = surface.session.change_markers.line_kind_snapshot();
        }
        let delta = inserted as isize - edit.len() as isize;
        let map = |byte: usize| {
            if byte >= edit.end {
                byte.checked_add_signed(delta).expect("mapped table range")
            } else {
                byte
            }
        };
        self.tables = std::mem::take(&mut self.tables)
            .into_values()
            .map(|range| {
                let range = map(range.start)..map(range.end);
                (range.start, range)
            })
            .collect();
        self.table_views
            .retain(|start, _| self.tables.contains_key(start));
        self.table_subscriptions
            .retain(|start, _| self.tables.contains_key(start));
    }
}

impl NativeMarkdownEditor {
    pub fn set_code_language(&mut self, language: Option<String>, cx: &mut Context<Self>) {
        self.features.language = language;
        self.configure_feature_mode();
        self.refresh_cache();
        cx.notify();
    }
    pub(super) fn configure_feature_mode(&mut self) {
        let language = self
            .features
            .language
            .clone()
            .or_else(|| self.source_mode.then(|| "markdown".into()));
        self.features.mode = language.as_ref().map_or(SyntaxMode::Prose, |language| {
            SyntaxMode::Code(language.clone())
        });
        let fold = match language.as_deref() {
            Some("markdown" | "md") | None => FoldLanguage::Markdown,
            Some("python" | "py") => FoldLanguage::Python,
            Some(_) => FoldLanguage::Delimited,
        };
        self.document.surface.session.source_mode = language.is_some();
        self.document.surface.configure_gutter(GutterConfig {
            mode: if language.is_some() {
                GutterMode::Code
            } else {
                GutterMode::Prose
            },
            language: fold,
        });
    }
    pub fn load_document(&mut self, text: &str, cx: &mut Context<Self>) {
        self.document.unmark();
        self.document.surface.replace_text(text);
        self.analysis_task = None;
        self.document
            .surface
            .session
            .change_markers
            .defer_updates(true, &self.document.surface.session.buffer);
        self.change_base = None;
        self.configure_feature_mode();
        self.features.composing = false;
        self.features.input_event = None;
        self.features.timer = None;
        self.features.selected = None;
        self.features.options_revision = 0;
        self.features.scroll.set_offset(point(px(0.), px(0.)));
        self.features.table_views.clear();
        self.features.table_subscriptions.clear();
        self.features.diagrams.clear();
        self.features.raw_tables.clear();
        self.features.row_bounds.borrow_mut().clear();
        self.features.link_backgrounds.clear();
        self.hovered_link = None;
        self.features.bubble_snapshot = None;
        self.features.slash_anchor = None;
        self.features.slash_bounds = None;
        if let Some(menu) = self.features.bubble.as_ref() {
            menu.update(cx, |menu, cx| menu.dismiss(cx));
        }
        self.refresh_cache();
        self.select_utf16(0, 0, cx);
    }
    pub fn input_text(&mut self, range: Option<Range<usize>>, text: &str, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.features.input_event = Some(SlashEvent::Typing);
        let effects = self.document.replace_text_utf16(range, text);
        self.finish_effects(effects, cx);
    }
    /// Control the shared native diagram CPU budget. Zero suspends pending jobs
    /// until the host restores capacity, without replacing their loading state.
    pub fn set_diagram_render_capacity(&self, capacity: usize) {
        self.features.diagram_queue.set_capacity(capacity);
    }
    pub fn gutter_bounds(&self) -> Option<Bounds<Pixels>> {
        *self.features.gutter_bounds.borrow()
    }
    pub fn input_marked(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let effects = self.document.replace_and_mark_utf16(range, text, selected);
        self.finish_effects(effects, cx);
    }
    pub fn select_utf16(&mut self, anchor: usize, head: usize, cx: &mut Context<Self>) {
        let effects = self
            .document
            .surface
            .set_selection_utf16(anchor.min(head)..anchor.max(head), head < anchor);
        self.finish_effects(effects, cx);
    }
    pub fn table_view(&self, start: usize) -> Option<Entity<TableView>> {
        self.features.table_views.get(&start).cloned()
    }
    /// Derived snapshots share the current canonical document revision.
    pub fn editor_features(&self) -> &EditorFeatures {
        &self.features.derived
    }
    pub fn syntax_error(&self) -> Option<&str> {
        self.features.syntax_error.as_deref()
    }
    pub fn bubble_menu(&self) -> Option<Entity<BubbleMenu>> {
        self.features.bubble.clone()
    }
    pub fn change_peek_focus(&self) -> &ChangePeekFocus {
        &self.features.peek_focus
    }
    pub fn slash_menu_bounds(&self) -> Option<scene::Rect> {
        self.features.slash_bounds
    }
    pub fn request_slash_menu(&mut self, cx: &mut Context<Self>) {
        self.slash_event(SlashEvent::Explicit, cx);
        cx.notify();
    }
    pub fn toggle_fold(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.document.surface.toggle_fold_at_line(line) {
            self.refresh_cache();
            self.invalidate_feature_rows(cx);
        }
    }
    pub fn toggle_change_peek(&mut self, byte: usize, cx: &mut Context<Self>) {
        self.document.surface.toggle_change_peek(byte);
        self.features.change_kinds = self
            .document
            .surface
            .session
            .change_markers
            .line_kind_snapshot();
        self.invalidate_feature_rows(cx);
    }
    pub fn revert_change(&mut self, byte: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let effects = self.document.surface.revert_change(byte);
        self.finish_effects(effects, cx);
    }
    pub fn diagram_view(&self, start: usize) -> Option<Entity<DiagramView>> {
        self.features
            .diagrams
            .get(&start)
            .map(|slot| slot.1.clone())
    }
    pub(super) fn invalidate_feature_rows(&mut self, cx: &mut Context<Self>) {
        let scroll = self.list.logical_scroll_top();
        self.list.reset(self.features.rows.len());
        self.list.scroll_to(scroll);
        cx.notify();
    }
    pub(super) fn synchronize_components(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.features.bubble.is_none() {
            let theme = self.document.surface.theme.bubble_menu.clone();
            let menu = cx.new(|cx| BubbleMenu::new(theme, window, cx));
            self.features.bubble_subscription =
                Some(
                    cx.subscribe_in(&menu, window, |editor, _, action, window, cx| {
                        if editor.read_only {
                            return;
                        }
                        let effects = editor.document.surface.format_selection(*action);
                        editor.finish_effects(effects, cx);
                        editor.focus.focus(window, cx);
                    }),
                );
            self.features.bubble = Some(menu);
        }
        let theme_changed = self.features.dark != self.dark;
        let width_changed =
            self.features.applied_width != Some(f32::from(self.features.bounds.size.width));
        if theme_changed {
            self.features.diagrams.clear();
            self.features.dark = self.dark;
        }
        let cursor = self.document.surface.cursor_byte();
        let selected = self
            .document
            .surface
            .selection_byte()
            .unwrap_or(cursor..cursor);
        let blocks: Vec<_> = self
            .features
            .derived
            .diagrams()
            .blocks
            .iter()
            .filter(|block| {
                matches!(self.features.mode, SyntaxMode::Prose)
                    && !block.is_editing(selected.start, selected.end)
            })
            .cloned()
            .collect();
        self.features.diagrams.retain(|byte, slot| {
            blocks
                .iter()
                .any(|block| block.range.start == *byte && block.source == slot.0)
        });
        for block in blocks {
            if let Some(slot) = self.features.diagrams.get(&block.range.start) {
                if width_changed {
                    slot.1.update(cx, |view, cx| {
                        view.set_width(f32::from(self.features.bounds.size.width), cx)
                    });
                }
                continue;
            }
            let start = block.range.start;
            let source = block.source.clone();
            let host = cx.entity().downgrade();
            let theme = self.document.surface.theme.diagram;
            let width = f32::from(self.features.bounds.size.width);
            let queue = self.features.diagram_queue.clone();
            let view = cx.new(|cx| {
                DiagramView::new_with_queue(
                    source.clone(),
                    theme,
                    width,
                    queue,
                    move |event, window, cx| {
                        let _ = host.update(cx, |editor, cx| {
                            if event == DiagramEvent::EditSource
                                && editor.document.surface.enter_diagram_source(&block)
                            {
                                editor.focus.focus(window, cx);
                                editor.refresh_cache();
                                editor.reveal_caret();
                            }
                            if event == DiagramEvent::Expanded {
                                editor.document.surface.slash_menu.close();
                                if let Some(menu) = editor.features.bubble.as_ref() {
                                    menu.update(cx, |menu, cx| menu.dismiss(cx));
                                }
                                let tables: Vec<_> =
                                    editor.features.table_views.values().cloned().collect();
                                cx.defer(move |cx| {
                                    for table in tables {
                                        table.update(cx, |table, cx| table.dismiss_menu(cx));
                                    }
                                });
                            }
                            cx.notify();
                        });
                    },
                    cx,
                )
            });
            let subscription = cx.subscribe(&view, |editor, _, event, cx| {
                if *event == DiagramEvent::LayoutChanged {
                    editor.invalidate_feature_rows(cx);
                }
            });
            self.features
                .diagrams
                .insert(start, (source, view, subscription));
        }
        if matches!(self.features.mode, SyntaxMode::Prose) && !self.read_only {
            for start in self.features.tables.keys().copied().collect::<Vec<_>>() {
                if self.features.raw_tables.contains(&start) {
                    continue;
                }
                if let Some(table) = self.features.table_views.get(&start) {
                    let table_theme_changed =
                        table.read(cx).theme != self.document.surface.theme.table;
                    if width_changed || table_theme_changed {
                        table.update(cx, |table, cx| {
                            table.theme = self.document.surface.theme.table.clone();
                            table.set_width(
                                (f32::from(self.features.bounds.size.width) - 32.).max(0.),
                                cx,
                            );
                        });
                    }
                    continue;
                }
                let read = cx.entity().downgrade();
                let write = read.clone();
                let document = TableDocument::hosted(
                    move |cx, visit| {
                        if let Some(editor) = read.upgrade() {
                            visit(&editor.read(cx).document.surface);
                        }
                    },
                    move |cx, visit| {
                        let _ = write.update(cx, |editor, cx| {
                            if !editor.read_only {
                                visit(&mut editor.document.surface);
                                cx.notify();
                            }
                        });
                    },
                );
                let theme = self.document.surface.theme.table.clone();
                let width = (f32::from(self.features.bounds.size.width) - 32.).max(0.);
                let table = cx.new(|cx| TableView::new(document, start, width, theme, window, cx));
                let subscription = cx.subscribe_in(
                    &table,
                    window,
                    move |editor, _, event, window, cx| match event {
                        TableEvent::Edited(effects) => editor.finish_effects(effects.clone(), cx),
                        TableEvent::DocumentFocus { raw } => {
                            if *raw {
                                editor.features.raw_tables.insert(start);
                            }
                            editor.focus.focus(window, cx);
                            editor.refresh_cache();
                            cx.notify();
                        }
                        TableEvent::Navigate(target) => {
                            cx.emit(NativeEditorEvent::Link(target.clone()))
                        }
                    },
                );
                self.features.table_views.insert(start, table);
                self.features
                    .table_subscriptions
                    .insert(start, subscription);
            }
        }
        self.features.applied_width = Some(f32::from(self.features.bounds.size.width));
    }
    pub(super) fn raw_table_at(&self, byte: usize) -> bool {
        self.features.tables.iter().any(|(start, range)| {
            self.features.raw_tables.contains(start) && range.start <= byte && byte < range.end
        })
    }
    pub(super) fn feature_widget_row(
        &mut self,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let cursor = self.document.surface.cursor_byte();
        let selection = self
            .document
            .surface
            .selection_byte()
            .unwrap_or(cursor..cursor);
        match self.features.derived.diagrams().row(
            line,
            selection.start,
            selection.end,
            false,
            !matches!(self.features.mode, SyntaxMode::Prose),
        ) {
            DiagramRow::Preview(block) => {
                if let Some(slot) = self.features.diagrams.get(&block.range.start) {
                    return Some(
                        div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .py(px(scene::diagram::BLOCK_SPACING))
                            .child(slot.1.clone())
                            .into_any_element(),
                    );
                }
            }
            DiagramRow::Hidden => return Some(div().into_any_element()),
            DiagramRow::Source => {}
        }
        let byte = self
            .cache
            .line(line)
            .expect("projected source line")
            .line_range
            .start;
        if matches!(self.features.mode, SyntaxMode::Prose)
            && !self.read_only
            && !self.features.raw_tables.contains(&byte)
        {
            if let Some(table) = self.features.table_views.get(&byte) {
                return Some(div().w_full().child(table.clone()).into_any_element());
            }
        }
        let _ = cx;
        None
    }
    pub(super) fn change_row(
        &self,
        line: usize,
        element: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let peek = self.document.surface.change_peek();
        let view = peek.as_ref().map(|peek| ChangePeekView {
            line: peek.line,
            chunk_start: peek.chunk_start,
            original: &peek.original,
            before: peek.before,
            focus: Some(&self.features.peek_focus),
        });
        let entity = cx.entity().downgrade();
        let action: Rc<ChangeMarkerHandler> = Rc::new(move |action, _, cx| {
            let _ = entity.update(cx, |editor, cx| {
                match action {
                    ChangeMarkerAction::TogglePeek(byte) => {
                        editor.document.surface.toggle_change_peek(byte);
                    }
                    ChangeMarkerAction::Close => editor.document.surface.close_change_peek(),
                    ChangeMarkerAction::Revert(byte) => {
                        let effects = editor.document.surface.revert_change(byte);
                        editor.finish_effects(effects, cx);
                    }
                }
                editor.invalidate_feature_rows(cx);
            });
        });
        render_gpui::change_markers::render_change_row(
            element,
            line,
            self.cache
                .line(line)
                .expect("projected source line")
                .line_range
                .start,
            self.features.change_kinds.get(&line).copied(),
            view.as_ref(),
            &self.document.surface.theme,
            action,
        )
    }
    pub(super) fn slash_event(&mut self, event: SlashEvent, cx: &mut Context<Self>) {
        if self.read_only {
            self.document.surface.slash_menu.close();
            return;
        }
        let now = self.features.clock.elapsed();
        self.document.surface.update_slash_menu(event, now);
        self.features.timer = self
            .document
            .surface
            .slash_menu
            .next_deadline()
            .map(|deadline| {
                cx.spawn(async move |editor, cx| {
                    cx.background_executor()
                        .timer(deadline.saturating_sub(now))
                        .await;
                    let _ = editor.update(cx, |editor, cx| {
                        editor.slash_event(SlashEvent::Tick, cx);
                        cx.notify();
                    });
                })
            });
    }
    pub(super) fn feature_effects(&mut self, effects: &[Effect], cx: &mut Context<Self>) {
        let composing = self.document.surface.is_composing();
        let input = self.features.input_event.take();
        let event = if composing {
            SlashEvent::Composition
        } else if self.features.composing {
            SlashEvent::CompositionEnd
        } else if effects
            .iter()
            .any(|effect| matches!(effect, Effect::DocumentChanged { .. }))
        {
            input.unwrap_or(SlashEvent::Other)
        } else if effects.contains(&Effect::SelectionChanged) {
            SlashEvent::Selection
        } else {
            SlashEvent::Tick
        };
        self.features.composing = composing;
        self.slash_event(event, cx);
    }
    pub(super) fn slash_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only || !self.focus.is_focused(window) || self.document.surface.is_composing()
        {
            return false;
        }
        let m = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if (m.control && !m.platform && !m.alt && key == "space")
            || (m.alt && !m.control && !m.platform && matches!(key, "`" | "i"))
        {
            self.slash_event(SlashEvent::Explicit, cx);
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if m.control || m.platform || m.alt || m.shift {
            return false;
        }
        let key = match key {
            "up" => SlashKey::Up,
            "down" => SlashKey::Down,
            "pageup" => SlashKey::PageUp,
            "pagedown" => SlashKey::PageDown,
            "enter" => SlashKey::Enter,
            "escape" => SlashKey::Escape,
            "tab" => SlashKey::Tab,
            _ => {
                if key == "backspace" {
                    self.features.input_event = Some(SlashEvent::Delete);
                }
                return false;
            }
        };
        let visible = (f32::from(window.viewport_size().height)
            * scene::slash::LIST_MAX_VIEWPORT_FRACTION
            / scene::slash::ROW_HEIGHT)
            .floor() as usize;
        if let Some(effects) =
            self.document
                .surface
                .handle_slash_key(key, self.features.clock.elapsed(), visible)
        {
            self.finish_effects(effects, cx);
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            true
        } else {
            false
        }
    }
    pub(super) fn point_rect(&self, byte: usize) -> Option<scene::Rect> {
        self.hits
            .borrow()
            .values()
            .flat_map(|hits| render_gpui::painted_chunks(hits))
            .find(|(hit, _)| hit.byte_range.start <= byte && byte <= hit.byte_range.end)
            .and_then(|(hit, _)| {
                let index = hit.layout_index_for_source_byte(byte);
                let p = hit.layout.position_for_index(index)?;
                let line = hit.layout.line_layout_for_index(index)?;
                let height = f32::from(line.unwrapped_layout.ascent).round()
                    + f32::from(line.unwrapped_layout.descent).round();
                let top = ((f32::from(hit.layout.line_height()) - height) / 2.).floor();
                Some(scene::Rect::from_xywh(
                    p.x.into(),
                    f32::from(p.y) + top,
                    1.,
                    height,
                ))
            })
    }
    pub(super) fn link_background_marks(
        &mut self,
        window: &mut Window,
    ) -> Vec<render_gpui::TextMark> {
        if self.source_mode || self.features.language.is_some() {
            self.features.link_backgrounds.clear();
            return Vec::new();
        }
        if let Some(range) = &self.hovered_link {
            self.features
                .link_backgrounds
                .entry((range.start, range.end))
                .or_default();
        }
        let now_ms = self.features.clock.elapsed().as_secs_f64() * 1000.;
        let mut marks = Vec::new();
        let hits = self.hits.borrow();
        self.features
            .link_backgrounds
            .retain(|&(start, end), motion| {
                let target = if self
                    .hovered_link
                    .as_ref()
                    .is_some_and(|range| range.start == start && range.end == end)
                {
                    1.
                } else {
                    0.
                };
                let (alpha, animating) = motion.sample(now_ms, target);
                if animating {
                    window.request_animation_frame();
                }
                if alpha > 0. {
                    if let Some(line) = hits
                        .values()
                        .flat_map(|hits| render_gpui::painted_chunks(hits))
                        .find(|(hit, _)| {
                            hit.byte_range.start <= start && start <= hit.byte_range.end
                        })
                        .and_then(|(hit, _)| {
                            hit.layout
                                .line_layout_for_index(hit.layout_index_for_source_byte(start))
                        })
                    {
                        let height = f32::from(line.unwrapped_layout.ascent).round()
                            + f32::from(line.unwrapped_layout.descent).round();
                        let top = ((self.document.surface.theme.line_height - height) / 2.).floor();
                        let mut background = color(self.document.surface.theme.accent);
                        background.a *= alpha * 0.1;
                        marks.push(render_gpui::TextMark {
                            range: start..end,
                            kind: render_gpui::TextMarkKind::InlineBackground {
                                color: background,
                                style: scene::theme::InlineBoxStyle {
                                    font_size: None,
                                    padding_x: 0.,
                                    top,
                                    height,
                                    radius: 0.,
                                },
                            },
                        });
                    }
                }
                alpha > 0. || target > 0. || animating
            });
        marks
    }
    pub(super) fn sync_feature_geometry(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resized = self.features.bounds.size != bounds.size;
        self.features.bounds = bounds;
        // Hit maps are rebuilt during child layout. Retain the painted anchor
        // for the next overlay build, as with the selection toolbar geometry.
        let slash_anchor = self
            .document
            .surface
            .slash_menu
            .context()
            .and_then(|context| {
                self.point_rect(
                    self.document
                        .surface
                        .session
                        .buffer
                        .char_to_byte(context.from),
                )
            });
        if self.features.slash_anchor != slash_anchor {
            self.features.slash_anchor = slash_anchor;
            cx.notify();
        }
        if let Some(menu) = self.features.bubble.clone() {
            let focus = !self.read_only
                && (self.focus.is_focused(window) || menu.read(cx).has_focus(window));
            let range = self.document.surface.selection_byte().unwrap_or_else(|| {
                let cursor = self.document.surface.cursor_byte();
                cursor..cursor
            });
            let key = (
                self.document.surface.doc_revision(),
                range.start,
                range.end,
                focus,
            );
            if self
                .features
                .bubble_selection_cache
                .as_ref()
                .is_none_or(|(previous, _)| previous != &key)
            {
                self.features.bubble_selection_cache =
                    Some((key, self.document.surface.bubble_selection(focus)));
            }
            let selection = self
                .features
                .bubble_selection_cache
                .as_ref()
                .unwrap()
                .1
                .clone();
            let arena = text::SourceArena::new();
            let rect = render_gpui::bubble_menu::selection_rect(
                self.cache.source_ref(&arena),
                selection.from..selection.to,
                |byte| self.point_rect(byte),
            );
            let theme = self.document.surface.theme.bubble_menu.clone();
            let snapshot = (selection.clone(), rect, self.dark);
            if self.features.bubble_snapshot.as_ref() != Some(&snapshot) {
                self.features.bubble_snapshot = Some(snapshot);
                menu.update(cx, |menu, cx| menu.sync(selection, rect, theme, cx));
            }
        }
        if resized {
            self.invalidate_feature_rows(cx);
        }
    }
    pub(super) fn feature_overlays(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        self.features.slash_bounds = None;
        if let Some(menu) = self.features.bubble.as_ref() {
            overlays.push(
                anchored()
                    .position(point(px(0.), px(0.)))
                    .child(
                        div()
                            .w(window.viewport_size().width)
                            .h(window.viewport_size().height)
                            .child(menu.clone()),
                    )
                    .into_any_element(),
            );
        }
        if !self.focus.is_focused(window) || self.read_only {
            return overlays;
        }
        self.document
            .surface
            .update_slash_menu(SlashEvent::Tick, self.features.clock.elapsed());
        let menu = &self.document.surface.slash_menu;
        if !menu.is_open() {
            return overlays;
        }
        let Some(caret) = self.features.slash_anchor else {
            return overlays;
        };
        let layout = render_gpui::slash::menu_layout(
            caret,
            scene::Size::new(
                window.viewport_size().width.into(),
                window.viewport_size().height.into(),
            ),
            menu.options().len(),
            scene::slash::LIST_MIN_WIDTH,
        );
        let selected = menu.selected();
        self.features.slash_bounds = Some(layout.bounds);
        let revision = menu.options_revision();
        if selected != self.features.selected || revision != self.features.options_revision {
            if let Some(selected) = selected {
                let top = render_gpui::slash::scroll_to_selection(
                    -f32::from(self.features.scroll.offset().y),
                    selected,
                    layout.list.size.height,
                );
                self.features.scroll.set_offset(point(px(0.), px(-top)));
            }
            self.features.selected = selected;
            self.features.options_revision = revision;
        }
        let entity = cx.entity().downgrade();
        overlays.push(
            deferred(render_gpui::slash::render_slash_menu(
                &layout,
                menu.options(),
                selected,
                &self.document.surface.theme.slash_menu,
                &self.features.scroll,
                Rc::new(move |index, window, cx| {
                    let _ = entity.update(cx, |editor, cx| {
                        let effects = editor.document.surface.pick_slash_command(index);
                        editor.finish_effects(effects, cx);
                        editor.focus.focus(window, cx);
                    });
                }),
            ))
            .with_priority(scene::editor_features::SLASH_MENU)
            .into_any_element(),
        );
        overlays
    }
}

impl NativeMarkdownEditor {
    pub(super) fn feature_syntax_row(
        &self,
        line: usize,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let syntax = self.features.derived.syntax()?;
        let source = self.cache.line(line)?.line_range.clone();
        let palette = render_gpui::Palette::from_theme(&self.document.surface.theme);
        let selection = self.document.surface.selection_byte();
        let hits = RefCell::new(Vec::new());
        let highlights = self.visible_find_ranges(source.clone());
        let arena = text::SourceArena::new();
        let callouts = self.features.derived.callouts();
        let link_visual = |range: &Range<usize>| {
            link_visual_for_source(
                self.cache
                    .slice(range.clone())
                    .as_deref()
                    .unwrap_or_default(),
            )
        };
        let context = render_gpui::RenderLineContext {
            content: self.cache.source_ref(&arena),
            callout_blocks: Some(&callouts.blocks),
            callout_body_rows: Some(&callouts.body_rows),
            cursor: self.document.surface.cursor_byte(),
            selection: selection.as_ref(),
            focused,
            blink_visible: self.blink,
            palette: &palette,
            highlight_ranges: &highlights,
            marks: &[],
            hovered_link: self.hovered_link.as_ref(),
            link_visual_at: Some(&link_visual),
            hits: Some(&hits),
            note_dir: self.note_dir.as_deref(),
            callout_collapsed_at: None,
            on_toggle_task: None,
            heading_collapsed_at: None,
            reading_mode: false,
            source_mode: self.source_mode,
            peek: false,
            table_source: false,
            on_table_menu: None,
            math_preview: None,
        };
        let gutter = self.features.derived.gutter();
        let element =
            if matches!(self.features.mode, SyntaxMode::Code(_)) && !gutter.folded.is_empty() {
                let start = gutter.projection.display_byte(source.start);
                let end = gutter.projection.text[start..]
                    .find('\n')
                    .map_or(gutter.projection.text.len(), |offset| start + offset);
                let entity = cx.entity().downgrade();
                let unfold: render_gpui::gutter::UnfoldRange = Rc::new(move |range, _, cx| {
                    let _ = entity.update(cx, |editor, cx| {
                        editor.document.surface.unfold_bytes(range);
                        editor.refresh_cache();
                        editor.invalidate_feature_rows(cx);
                    });
                });
                Some(
                    render_gpui::gutter::render_fold_line(
                        &gutter.projection,
                        start..end,
                        &self.document.surface.theme.gutter,
                        unfold,
                        |range, _| {
                            render_gpui::code_syntax::render_code_line(syntax, range, &context)
                                .unwrap_or_else(|| div().into_any_element())
                        },
                    )
                    .into_any_element(),
                )
            } else {
                render_gpui::code_syntax::render_syntax_line_at_revision(
                    syntax,
                    source.clone(),
                    &context,
                    self.document.surface.doc_revision(),
                )
            };
        if element.is_some() {
            self.hits.borrow_mut().insert(line, hits.into_inner());
        }
        let _ = window;
        element
    }
    pub(super) fn decorate_feature_row(
        &self,
        line: usize,
        element: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut element = self.change_row(line, element, cx);
        let snapshot = self.features.derived.gutter();
        if snapshot.visible {
            let range = self
                .cache
                .line(line)
                .expect("projected source line")
                .line_range
                .clone();
            let marker = render_gpui::gutter::marker_for_line(
                line,
                &snapshot.regions,
                &snapshot.folded,
                range.start,
                range.end,
            );
            let has_open = snapshot.regions.iter().any(|region| {
                !snapshot.folded.contains(&region.range)
                    && self.features.rows.binary_search(&region.line).is_ok()
            });
            let layout = render_gpui::gutter::GutterLayout::measure(
                &self.document.surface.theme.gutter,
                snapshot.source_lines,
                has_open,
                8.,
                window,
            );
            let height = self
                .features
                .row_bounds
                .borrow()
                .get(&line)
                .map_or(24., |bounds| f32::from(bounds.size.height));
            let entity = cx.entity().downgrade();
            let toggle: render_gpui::gutter::ToggleFold = Rc::new(move |line, _, cx| {
                let _ = entity.update(cx, |editor, cx| {
                    editor.document.surface.toggle_fold_at_line(line);
                    editor.refresh_cache();
                    editor.invalidate_feature_rows(cx);
                });
            });
            // The virtual-list host paints one continuous viewport border.
            // Per-row borders would overlap and stop at the final source line.
            let mut gutter_theme = self.document.surface.theme.gutter.clone();
            gutter_theme.border.a = 0.;
            let gutter = render_gpui::gutter::render_gutter(
                layout,
                &[render_gpui::gutter::GutterRow {
                    source_line: line,
                    top: 0.,
                    height,
                    marker,
                }],
                height,
                &gutter_theme,
                toggle,
            );
            element = div()
                .w_full()
                .flex()
                .items_start()
                .child(gutter)
                .child(div().flex_1().min_w_0().child(element))
                .into_any_element();
        }
        let geometry = self.features.row_bounds.clone();
        let entity = cx.entity().downgrade();
        div()
            .relative()
            .w_full()
            .child(element)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, _, cx| {
                        let previous = geometry.borrow_mut().insert(line, bounds);
                        if previous
                            .is_some_and(|previous| previous.size.height != bounds.size.height)
                        {
                            let _ = entity.update(cx, |_, cx| cx.notify());
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod row_projection_tests {
    use super::*;

    fn snapshots(source: &str) -> (NativeDocument, EditorFeatures, DocumentCache) {
        let document = NativeDocument::new(source);
        let mut derived = EditorFeatures::default();
        derived
            .synchronize(&document.surface, SyntaxMode::Prose)
            .unwrap();
        let mut cache = DocumentCache::new();
        cache.update(document.surface.doc_revision(), source.to_owned());
        (document, derived, cache)
    }

    #[test]
    fn identity_projection_requires_matching_physical_line_coordinates() {
        for source in ["", "one\ntwo\n", "one\r\ntwo\r\n"] {
            let (_, derived, cache) = snapshots(source);
            assert!(can_use_contiguous_rows(
                &derived,
                cache.line_count(),
                false,
                false,
                true
            ));
        }
        for source in ["one\rtwo\n", "one\u{2028}two\n", "one\u{2029}two\n"] {
            let (_, derived, cache) = snapshots(source);
            assert!(!can_use_contiguous_rows(
                &derived,
                cache.line_count(),
                false,
                false,
                true
            ));
        }
    }

    #[test]
    fn table_and_diagram_presentations_keep_the_filtered_projection() {
        let (_, derived, cache) = snapshots("| A | B |\n| - | - |\n| x | y |\n");
        assert!(!can_use_contiguous_rows(
            &derived,
            cache.line_count(),
            false,
            false,
            false
        ));
        for (source, read_only) in [(true, false), (false, true)] {
            assert!(can_use_contiguous_rows(
                &derived,
                cache.line_count(),
                source,
                read_only,
                false
            ));
        }
        let (_, derived, cache) = snapshots("```mermaid\nA-->B\n```\ntail\n");
        assert!(!derived.diagrams().blocks.is_empty());
        assert!(!can_use_contiguous_rows(
            &derived,
            cache.line_count(),
            false,
            false,
            true
        ));
        assert!(can_use_contiguous_rows(
            &derived,
            cache.line_count(),
            true,
            false,
            true
        ));
    }

    #[test]
    fn folded_source_keeps_the_filtered_projection_in_every_presentation() {
        let (mut document, mut derived, cache) = snapshots("a\nb\nc");
        assert!(document.surface.fold_bytes(2..4));
        derived
            .synchronize(&document.surface, SyntaxMode::Prose)
            .unwrap();
        assert!(!derived.gutter().folded.is_empty());
        for (source, read_only) in [(false, false), (true, false), (false, true)] {
            assert!(!can_use_contiguous_rows(
                &derived,
                cache.line_count(),
                source,
                read_only,
                true
            ));
        }
    }
}
