//! Native Markdown input, history and geometry. The save coordinator belongs to
//! the host; all interactive text state belongs to the shared editing surface.

use std::{
    cell::RefCell, collections::BTreeMap, ops::Range, path::PathBuf, rc::Rc, time::Duration,
};

use editor_api::{EditorSurface, HostEvent, KeyAction, KeyModifiers};
use editor_native::NativeEditorSurface;
use engine::{Command, Effect, Transaction, UndoGroupKind};
use gpui::prelude::*;
use gpui::{
    canvas, div, list, px, size, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle,
    ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    ListAlignment, ListState, MouseButton, Pixels, Point, UTF16Selection, Window,
};
use render_gpui::{DocumentCache, LineTextHit};
use text::{Position, TextRange};

mod analysis;
mod commands;
mod features;
mod ime;
mod link_motion;
mod math;
mod pane;
mod profiling;
mod rows;
pub use commands::soft_break_prefix;
pub use pane::{EditorPane, EditorPaneKind};

use crate::MarkdownCommand;

/// The shared font bundle for the application and standalone editor hosts,
/// the same files the web bundle ships: Inter for UI text, Lilex for code
/// (the monospace family on every platform), DejaVu Sans, the fallback that
/// draws the UI's symbols (arrows, key symbols, ballot boxes), and Noto Sans
/// JP, the variable face that draws Japanese the same way everywhere.
/// CoreText uses Inter's variable axes; other platforms retain explicit
/// static weights.
pub fn bundled_text_fonts() -> Vec<std::borrow::Cow<'static, [u8]>> {
    let shared: [&'static [u8]; 5] = [
        include_bytes!("../../../apps/desktop/assets/fonts/Lilex-Regular.ttf"),
        include_bytes!("../../../apps/desktop/assets/fonts/Lilex-Bold.ttf"),
        include_bytes!("../../../apps/desktop/assets/fonts/DejaVuSans.ttf"),
        include_bytes!("../../../apps/desktop/assets/fonts/DejaVuSans-Bold.ttf"),
        include_bytes!("../../../apps/desktop/assets/fonts/NotoSansJP-Variable.ttf"),
    ];
    #[cfg(target_os = "macos")]
    let mut fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        include_bytes!("../../../apps/desktop/assets/fonts/InterVariable.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/InterVariable-Italic.ttf")
            .as_slice()
            .into(),
    ];
    #[cfg(not(target_os = "macos"))]
    let mut fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-Regular.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-Medium.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-SemiBold.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-Bold.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-RegularItalic.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-MediumItalic.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-SemiBoldItalic.ttf")
            .as_slice()
            .into(),
        include_bytes!("../../../apps/desktop/assets/fonts/Inter-BoldItalic.ttf")
            .as_slice()
            .into(),
    ];
    fonts.extend(shared.into_iter().map(std::borrow::Cow::Borrowed));
    fonts
}

/// One canonical engine session, including frontmatter even when its rows are
/// hidden by the property panel. Source mode never swaps buffers or histories.
pub struct NativeDocument {
    pub surface: NativeEditorSurface,
    composition_origin: Option<ime::CompositionOrigin>,
    search_body_only: bool,
}

impl NativeDocument {
    pub fn new(content: &str) -> Self {
        let mut surface = NativeEditorSurface::new(scene::Size::new(692.0, 720.0));
        surface.replace_text(content);
        surface.theme = editor_theme(false);
        Self {
            surface,
            composition_origin: None,
            search_body_only: false,
        }
    }

    pub fn body_start(&self) -> usize {
        let rope = self.surface.session.buffer.snapshot();
        let first = rope.line(0);
        if first != "---\n" && first != "---\r\n" {
            return 0;
        }
        let mut offset = first.len_bytes();
        for line in rope.lines().skip(1) {
            let end = offset + line.len_bytes();
            if line == "---\n" || line == "---\r\n" || line == "---" {
                return end;
            }
            offset = end;
        }
        0
    }

    pub fn search(
        &mut self,
        query: &str,
        body_only: bool,
        active: Option<usize>,
        select: bool,
    ) -> usize {
        if self.search_body_only != body_only {
            let deferred = self.surface.find.is_deferred();
            self.surface.find = editor_native::FindState::default();
            self.surface.defer_find(deferred);
            self.search_body_only = body_only;
        }
        let deferred = self.surface.find.is_deferred();
        if deferred {
            self.surface
                .set_find_scope_start(if body_only { self.body_start() } else { 0 });
        }
        self.surface
            .update_search_decorations(query, Default::default(), active);
        if select {
            self.surface.flush_find();
        }
        if self.surface.find.truncated && !deferred {
            self.surface.find.ranges =
                text::search::SearchMatcher::compile(query, Default::default())
                    .map(|matcher| matcher.ranges(self.surface.find.text()))
                    .unwrap_or_default();
            self.surface.find.truncated = false;
        }
        if body_only && !deferred {
            let start = self.body_start();
            self.surface
                .find
                .ranges
                .retain(|range| range.start >= start);
        }
        self.surface.find.active = active.filter(|index| *index < self.surface.find.ranges.len());
        if select {
            self.surface.select_find_match();
        }
        self.surface.find.ranges.len()
    }

    /// Adopt a host merge or property edit as one undoable transaction. Find the
    /// smallest scalar-aligned splice and map both selection ends through it.
    pub fn reconcile(&mut self, content: &str) -> bool {
        let old = self.surface.document_text();
        if old == content {
            return false;
        }
        if self.surface.is_composing() {
            self.unmark();
        }
        let prefix = old
            .chars()
            .zip(content.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let old_len = old.chars().count();
        let new_len = content.chars().count();
        let suffix = old
            .chars()
            .rev()
            .zip(content.chars().rev())
            .take(old_len.min(new_len) - prefix)
            .take_while(|(a, b)| a == b)
            .count();
        let old_end = old_len - suffix;
        let new_end = new_len - suffix;
        let map = |p: Position| {
            Position(if p.0 <= prefix {
                p.0
            } else if p.0 >= old_end {
                new_end + p.0 - old_end
            } else {
                new_end
            })
        };
        let cursor = &self.surface.session.cursor;
        let tx = Transaction {
            ops: vec![engine::transaction::EditOp::Replace {
                range: TextRange::new(Position(prefix), Position(old_end)),
                text: content
                    .chars()
                    .skip(prefix)
                    .take(new_end - prefix)
                    .collect(),
            }],
            anchor_after: map(cursor.anchor),
            cursor_after: map(cursor.head),
        };
        self.surface
            .handle_event(HostEvent::EngineCommand(Command::ApplyEdit {
                tx,
                group: UndoGroupKind::Boundary,
            }));
        true
    }
}

/// Hooks for separately shipped syntax, diagram, callout, menu, table and gutter
/// features. A decorator receives the production line and its source geometry;
/// it must keep returned text hits in canonical document byte coordinates.
pub trait NativeRenderHooks {
    fn marks(
        &self,
        _content: &text::SourceSnapshot,
        _surface: &NativeEditorSurface,
        _original: Option<&str>,
    ) -> Vec<render_gpui::TextMark> {
        Vec::new()
    }
    fn decorate_line(
        &self,
        _line: &parser::ParsedLine,
        element: AnyElement,
        _hits: &[LineTextHit],
        _surface: &NativeEditorSurface,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        element
    }
    fn overlay(
        &self,
        _surface: &NativeEditorSurface,
        _source_mode: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }
    fn table_menu(&self, _point: Point<Pixels>, _window: &mut Window, _cx: &mut App) {}
}

#[derive(Clone, Debug)]
pub struct NativeInlineEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

#[derive(Clone, Debug)]
pub struct NativeDocumentChange {
    pub snapshot: ropey::Rope,
    pub inline: Option<NativeInlineEdit>,
    pub body_start: usize,
}

#[derive(Clone, Debug)]
pub enum NativeEditorEvent {
    Changed(NativeDocumentChange),
    Find,
    FindUpdated {
        query: String,
        matches: std::sync::Arc<[Range<usize>]>,
        active: Option<usize>,
    },
    Save,
    Link(String),
}

/// Colors are transcribed from measured-theme.json. Typography and geometry are
/// measured in CSS pixels; GPUI receives explicit pixel sizes rather than rems.
pub fn editor_theme(dark: bool) -> scene::Theme {
    let rgba = |r: u8, g: u8, b: u8, a: f32| {
        scene::Color::rgba(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            a,
        )
    };
    let foreground = if dark {
        rgba(223, 225, 229, 1.0)
    } else {
        rgba(23, 24, 27, 1.0)
    };
    let accent = if dark {
        rgba(74, 163, 236, 1.0)
    } else {
        rgba(12, 108, 190, 1.0)
    };
    use scene::theme::{EditorTypography, HeadingTypography};
    let heading = |font_size, line_height, weight| HeadingTypography {
        font_size,
        line_height,
        weight,
    };
    scene::Theme {
        prose: Some(scene::theme::ProseStyle {
            inline_code: scene::theme::InlineBoxStyle {
                font_size: Some(13.5),
                padding_x: 4.0,
                top: 1.0,
                height: 21.0,
                radius: 4.0,
            },
            highlight: scene::theme::InlineBoxStyle {
                font_size: None,
                padding_x: 2.0,
                top: 2.0,
                height: 19.0,
                radius: 2.0,
            },
            marker_gap: 4.84375,
            marker_lane: 0.0,
            bullet_width: 8.125,
            task_size: 16.0,
            task_radius: 8.0,
            task_bottom_bias: 0.1875,
            task_border: rgba(209, 213, 219, 1.0),
            task_background: scene::Color::WHITE,
            checked_text: rgba(156, 163, 175, 1.0),
            quote_padding: 14.0,
            quote_marker_visible: true,
            quote_marker_color: Some(if dark {
                rgba(107, 114, 128, 1.0)
            } else {
                scene::Color::TRANSPARENT
            }),
            quote_rail_inset: 6.0,
            quote_rail_width: 2.0,
            quote_rail_color: accent,
            rule_height: 32.0,
            rule_color: rgba(209, 213, 219, 1.0),
            underline_links: true,
            link_icon: true,
        }),
        typography: Some(EditorTypography {
            body_weight: 500.0,
            headings: [
                heading(30.0, 36.0, 700.0),
                heading(24.0, 30.0, 600.0),
                heading(20.55, 26.715, 600.0),
                heading(17.25, 24.15, 600.0),
                heading(15.0, 24.0, 600.0),
                heading(15.0, 24.0, 600.0),
            ],
            letter_spacing: 0.13,
        }),
        background: if dark {
            rgba(28, 29, 33, 1.0)
        } else {
            rgba(255, 255, 255, 1.0)
        },
        foreground,
        muted: rgba(107, 114, 128, 1.0),
        selection: scene::Color { a: 0.3, ..accent },
        caret: rgba(0, 0, 0, 1.0),
        accent,
        code_bg: if dark {
            rgba(255, 255, 255, 0.08)
        } else {
            rgba(0, 0, 0, 0.05)
        },
        code_fg: foreground,
        quote_bg: rgba(0, 0, 0, 0.0),
        quote_border: rgba(107, 114, 128, 1.0),
        highlight_bg: scene::Color { a: 0.2, ..accent },
        // The shared typography (`ui_core::TYPOGRAPHY`, which this crate
        // does not depend on): the shell's tests hold these names to it.
        font_family: "Inter".into(),
        font_fallbacks: [
            "DejaVu Sans",
            "Noto Sans JP",
            "Hiragino Sans",
            "Yu Gothic UI",
            "Yu Gothic",
            "Noto Sans CJK JP",
            "Meiryo",
            "system-ui",
            "Segoe UI",
            "sans-serif",
        ]
        .map(Into::into)
        .to_vec(),
        font_features: vec![
            ("calt".into(), 1),
            ("cv05".into(), 1),
            ("liga".into(), 0),
            ("clig".into(), 0),
        ],
        mono_font_family: "Lilex".into(),
        font_size: 15.0,
        line_height: 24.0,
        ..scene::Theme::editor_features(dark)
    }
}

pub type NativeImageResolver = Rc<dyn Fn(&str) -> Option<String>>;

pub struct NativeMarkdownEditor {
    pub document: NativeDocument,
    cache: DocumentCache,
    previous: text::TextBuffer,
    features: features::NativeFeatures,
    focus: FocusHandle,
    list: ListState,
    hits: Rc<RefCell<BTreeMap<usize, Vec<LineTextHit>>>>,
    source_mode: bool,
    read_only: bool,
    dark: bool,
    body_line: usize,
    body_start: usize,
    image_resolver: Option<NativeImageResolver>,
    dragging: bool,
    hovered_link: Option<Range<usize>>,
    blink: bool,
    was_focused: bool,
    blink_generation: u64,
    note_dir: Option<PathBuf>,
    hooks: Option<Rc<dyn NativeRenderHooks>>,
    change_base: Option<String>,
    analysis_task: Option<gpui::Task<()>>,
    visible_find: Option<(String, text::search::SearchMatcher)>,
    math: BTreeMap<(String, bool, bool), render_gpui::MathPreview>,
}

impl EventEmitter<NativeEditorEvent> for NativeMarkdownEditor {}
impl Focusable for NativeMarkdownEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl NativeMarkdownEditor {
    pub fn new(content: &str, read_only: bool, cx: &mut Context<Self>) -> Self {
        let mut document = NativeDocument::new(content);
        document.surface.defer_find(true);
        document
            .surface
            .session
            .change_markers
            .defer_updates(true, &document.surface.session.buffer);
        let previous = document.surface.session.buffer.clone();
        let mut this = Self {
            document,
            previous,
            cache: DocumentCache::new(),
            features: features::NativeFeatures::new(cx),
            focus: cx.focus_handle(),
            list: ListState::new(0, ListAlignment::Top, px(24.0)),
            hits: Rc::default(),
            source_mode: false,
            read_only,
            dark: false,
            body_line: 0,
            body_start: 0,
            image_resolver: None,
            dragging: false,
            hovered_link: None,
            blink: true,
            was_focused: false,
            blink_generation: 0,
            note_dir: None,
            hooks: None,
            change_base: None,
            analysis_task: None,
            visible_find: None,
            math: BTreeMap::new(),
        };
        this.configure_feature_mode();
        this.refresh_cache();
        let start = this.body_start;
        this.document
            .surface
            .select_click_byte(start, Default::default(), 1);
        this
    }

    fn refresh_cache(&mut self) {
        let mut profile = profiling::Profile::new("cache");
        let surface = &self.document.surface;
        let updated = !self.cache.is_current(surface.doc_revision());
        if updated {
            self.cache.update_source(
                surface.doc_revision(),
                text::SourceSnapshot::from_rope(surface.session.buffer.snapshot()),
            );
            profile.step("parse");
            self.body_start = self.document.body_start();
            self.previous = surface.session.buffer.clone();
        }
        profile.step("frontmatter");
        let body_start = self.body_start;
        let body_line = if self.source_mode || self.features.language.is_some() {
            0
        } else {
            self.cache
                .slice(0..body_start)
                .unwrap_or_default()
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
        };
        let scroll = self.list.logical_scroll_top();
        let anchor = self.features.rows.get(scroll.item_ix);
        let features_changed = self.features.synchronize(
            surface,
            &self.cache,
            body_line,
            self.source_mode || self.features.language.is_some(),
            self.read_only,
        );
        profile.step("features");
        let count = self.features.rows.len();
        if updated
            || features_changed
            || self.list.item_count() != count
            || self.body_line != body_line
        {
            self.list.reset(count);
            let item_ix = anchor
                .map(|line| {
                    self.features
                        .rows
                        .binary_search(&line)
                        .unwrap_or_else(|index| index)
                })
                .unwrap_or(scroll.item_ix)
                .min(count.saturating_sub(1));
            self.list.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: scroll.offset_in_item,
            });
        }
        self.body_line = body_line;
    }

    pub fn set_presentation(
        &mut self,
        dark: bool,
        source: bool,
        note_dir: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.dark == dark && self.source_mode == source && self.note_dir == note_dir {
            return;
        }
        self.dark = dark;
        self.document.surface.theme = editor_theme(dark);
        self.source_mode = source;
        self.configure_feature_mode();
        self.note_dir = note_dir;
        self.refresh_cache();
        if !source && self.document.surface.cursor_byte() < self.body_start {
            self.document
                .surface
                .select_click_byte(self.body_start, Default::default(), 1);
        }
        self.hits.borrow_mut().clear();
        cx.notify();
    }

    pub fn set_change_base(&mut self, base: Option<&str>, cx: &mut Context<Self>) {
        if self.change_base.as_deref() != base {
            self.change_base = base.map(str::to_string);
            self.document.surface.set_change_base(base);
            self.features.change_kinds = self
                .document
                .surface
                .session
                .change_markers
                .line_kind_snapshot();
            self.schedule_analysis(cx);
            self.invalidate_feature_rows(cx);
        }
    }

    pub fn set_image_resolver(&mut self, resolver: NativeImageResolver) {
        self.image_resolver = Some(resolver);
    }

    pub fn scroll_by(&mut self, pixels: f32, cx: &mut Context<Self>) {
        self.list.scroll_by(px(pixels));
        cx.notify();
    }

    pub fn scroll_offset(&self) -> f32 {
        f32::from(self.list.estimated_scroll_metrics().scroll_top)
    }

    pub fn source_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let hits = self.hits.borrow();
        let (hit, bounds) = hits
            .values()
            .flat_map(|hits| render_gpui::painted_chunks(hits))
            .find(|(hit, _)| {
                hit.byte_range.start <= range.start && range.start <= hit.byte_range.end
            })?;
        let from = hit
            .layout
            .position_for_index(hit.layout_index_for_source_byte(range.start))?;
        let to = hit
            .layout
            .position_for_index(hit.layout_index_for_source_byte(range.end))?;
        Some(if from.y == to.y {
            Bounds {
                origin: from,
                size: size((to.x - from.x).max(px(1.0)), hit.layout.line_height()),
            }
        } else {
            bounds
        })
    }

    pub fn set_hooks(&mut self, hooks: Rc<dyn NativeRenderHooks>, cx: &mut Context<Self>) {
        self.hooks = Some(hooks);
        cx.notify();
    }

    pub fn set_content(&mut self, content: &str, cx: &mut Context<Self>) {
        if self.document.reconcile(content) {
            self.refresh_cache();
            self.schedule_analysis(cx);
            self.hits.borrow_mut().clear();
            cx.notify();
        }
    }

    pub fn find(
        &mut self,
        query: &str,
        active: Option<usize>,
        select: bool,
        cx: &mut Context<Self>,
    ) {
        let query = query.trim();
        if self.visible_find.as_ref().map(|(query, _)| query.as_str()) != Some(query) {
            self.visible_find = (!query.contains(['\n', '\r']) && !query.is_empty())
                .then(|| text::search::SearchMatcher::compile(query, Default::default()))
                .flatten()
                .map(|matcher| (query.to_owned(), matcher));
        }
        self.document
            .search(query, !self.source_mode, active, select);
        if select {
            self.reveal_caret();
        }
        self.schedule_analysis(cx);
        cx.notify();
    }

    pub fn find_matches(&self) -> (std::sync::Arc<[Range<usize>]>, Option<usize>) {
        (
            self.document.surface.find.shared_ranges(),
            self.document.surface.find.active,
        )
    }

    pub fn flush_find(&mut self, cx: &mut Context<Self>) {
        self.document.surface.flush_find();
        self.publish_find(cx);
    }

    fn publish_find(&self, cx: &mut Context<Self>) {
        let (matches, active) = self.find_matches();
        cx.emit(NativeEditorEvent::FindUpdated {
            query: self.document.surface.find.query().to_owned(),
            matches,
            active,
        });
        // Literal row highlights are already exact in the input frame. Only
        // cross-line queries need another editor frame when the index arrives.
        if self.visible_find.is_none() && !self.document.surface.find.query().is_empty() {
            cx.notify();
        }
    }

    pub(super) fn visible_find_ranges(&self, range: Range<usize>) -> Vec<Range<usize>> {
        if !self.source_mode && range.start < self.body_start {
            return Vec::new();
        }
        if let Some((_, matcher)) = &self.visible_find {
            return matcher
                .ranges(&self.cache.slice(range.clone()).unwrap_or_default())
                .into_iter()
                .map(|matched| range.start + matched.start..range.start + matched.end)
                .collect();
        }
        self.document.surface.find.ranges_in(range).to_vec()
    }

    pub fn select_bytes(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.document.surface.select_visual_line_bytes(range, false);
        self.slash_event(editor_native::slash::SlashEvent::Selection, cx);
        self.reveal_caret();
        cx.notify();
    }

    pub fn reveal_position(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        let buffer = &self.document.surface.session.buffer;
        let row = line
            .saturating_sub(1)
            .min(buffer.len_lines().saturating_sub(1));
        let start = buffer.line_start(row);
        let end = start.0
            + column
                .saturating_sub(1)
                .min(buffer.line_str(row).chars().count());
        let byte = buffer.char_to_byte(Position(end));
        self.select_bytes(byte..byte, cx);
    }

    pub fn copy(&self, cx: &mut Context<Self>) {
        if let Some(range) = self.document.surface.selection_byte() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.cache.slice(range).unwrap_or_default().into_owned(),
            ));
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.command(Command::Paste(text), cx);
        }
    }

    pub fn cut(&mut self, cx: &mut Context<Self>) {
        self.command(Command::Cut, cx);
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.select_bytes(
            if self.source_mode { 0 } else { self.body_start }..self.cache.source().len(),
            cx,
        );
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        self.command(if redo { Command::Redo } else { Command::Undo }, cx);
    }

    pub fn command(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.read_only
            && !matches!(
                command,
                Command::SelectAll
                    | Command::SelectRange(_)
                    | Command::SetSelection { .. }
                    | Command::Move { .. }
            )
        {
            return;
        }
        if matches!(&command, Command::InsertText(_)) {
            self.features.input_event = Some(editor_native::slash::SlashEvent::Typing);
        }
        let effects = self.document.dispatch(command).effects;
        self.finish_effects(effects, cx);
    }

    pub fn format(&mut self, command: MarkdownCommand, cx: &mut Context<Self>) {
        let command = match command {
            MarkdownCommand::Bold => Command::Wrap {
                marker: "**".into(),
            },
            MarkdownCommand::Italic => Command::Wrap { marker: "*".into() },
            MarkdownCommand::Highlight => Command::Wrap {
                marker: "==".into(),
            },
            MarkdownCommand::InlineCode => Command::Wrap { marker: "`".into() },
            MarkdownCommand::Link => self.document.link_edit(),
            MarkdownCommand::BulletList => Command::ToggleList(engine::command::ListKind::Bullet),
            MarkdownCommand::NumberedList => {
                Command::ToggleList(engine::command::ListKind::Numbered)
            }
            MarkdownCommand::TaskList => Command::ToggleList(engine::command::ListKind::Task),
            MarkdownCommand::Quote => Command::ToggleBlockquote,
        };
        self.command(command, cx);
    }

    fn finish_effects(&mut self, effects: Vec<Effect>, cx: &mut Context<Self>) {
        let mut profile = profiling::Profile::new("finish");
        self.feature_effects(&effects, cx);
        let inline = self.apply_inline_effects(&effects);
        let changed = effects
            .iter()
            .any(|effect| matches!(effect, Effect::DocumentChanged { .. }));
        for effect in effects {
            if let Effect::SetClipboard(text) = effect {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
        profile.step("input_features");
        self.document.surface.refresh_find();
        self.schedule_analysis(cx);
        profile.step("find");
        self.refresh_cache();
        profile.step("cache");
        self.reveal_caret();
        self.restart_blink(cx);
        if changed {
            cx.emit(NativeEditorEvent::Changed(NativeDocumentChange {
                snapshot: self.document.surface.session.buffer.snapshot(),
                inline,
                body_start: self.body_start,
            }));
        }
        profile.step("event");
        cx.notify();
    }

    fn apply_inline_effects(&mut self, effects: &[Effect]) -> Option<NativeInlineEdit> {
        if self.source_mode || self.features.language.is_some() {
            return None;
        }
        let mut changes = effects.iter().filter_map(|effect| match effect {
            Effect::DocumentChanged {
                range,
                inserted_len,
            } => Some((*range, *inserted_len)),
            _ => None,
        });
        let (range, inserted) = changes.next()?;
        if changes.next().is_some() {
            return None;
        }
        let bytes = self.previous.char_to_byte(range.start)..self.previous.char_to_byte(range.end);
        if bytes.start < self.body_start {
            return None;
        }
        let replacement = self.document.surface.session.buffer.slice(TextRange::new(
            range.start,
            Position(range.start.0 + inserted),
        ));
        let line = self.cache.inline_line(bytes.clone(), &replacement)?;
        if !self
            .features
            .derived
            .accepts_inline_edit(self.cache.line(line)?.line_range.clone())
        {
            return None;
        }
        let revision = self.document.surface.doc_revision();
        if !self
            .cache
            .replace_inline(revision, bytes.clone(), &replacement)
        {
            return None;
        }
        self.features.adopt_inline_edit(
            &self.document.surface,
            self.cache.source().clone(),
            bytes.clone(),
            replacement.len(),
        );
        if let Ok(index) = self.features.rows.binary_search(&line) {
            let scroll = self.list.logical_scroll_top();
            self.list.splice(index..index + 1, 1);
            self.list.scroll_to(scroll);
        }
        self.previous = self.document.surface.session.buffer.clone();
        Some(NativeInlineEdit {
            range: bytes,
            replacement,
        })
    }

    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink = true;
        self.blink_generation = self.blink_generation.wrapping_add(1);
        let generation = self.blink_generation;
        cx.spawn(async move |editor, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(530))
                .await;
            let keep = editor
                .update(cx, |editor, cx| {
                    if editor.blink_generation != generation {
                        return false;
                    }
                    editor.blink = !editor.blink;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }

    fn reveal_caret(&mut self) {
        let source_line = self.document.surface.caret_line();
        let line = self
            .features
            .rows
            .binary_search(&source_line)
            .unwrap_or_else(|index| index);
        if line < self.list.item_count() {
            self.list.scroll_to_reveal_item(line);
        }
    }

    fn byte_at(&self, point: Point<Pixels>, insertion: bool) -> Option<usize> {
        let hits = self.hits.borrow();
        hits.values()
            .flat_map(|hits| render_gpui::painted_chunks(hits))
            .min_by(|(_, a), (_, b)| distance(point, *a).total_cmp(&distance(point, *b)))
            .map(|(hit, _)| {
                let index = if insertion {
                    hit.layout.closest_index_for_position(point)
                } else {
                    hit.layout.index_for_position(point)
                }
                .unwrap_or_else(|index| index);
                hit.source_byte_for_layout_index(index)
            })
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || self.slash_key(event, window, cx) {
            return;
        }
        if self.document.surface.is_composing() {
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let mods = event.keystroke.modifiers;
        let meta = mods.platform;
        if meta && key == "f" {
            cx.emit(NativeEditorEvent::Find);
        } else if meta && key == "s" {
            cx.emit(NativeEditorEvent::Save);
        } else if meta && key == "c" {
            if let Some(range) = self.document.surface.selection_byte() {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.cache.slice(range).unwrap_or_default().into_owned(),
                ));
            }
        } else if meta && key == "v" {
            if !self.read_only {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let command = if mods.shift {
                        Command::PastePlain(text)
                    } else {
                        Command::Paste(text)
                    };
                    self.command(command, cx);
                }
            }
        } else if meta && key == "k" && !mods.shift {
            self.format(MarkdownCommand::Link, cx);
        } else if key == "enter" && mods.shift && !meta && !mods.alt && !mods.control {
            let surface = &mut self.document.surface;
            let prefix = soft_break_prefix(
                &surface.session.buffer.line_str(surface.caret_line()),
                surface
                    .session
                    .in_literal_block(surface.session.cursor.head),
            );
            self.command(Command::InsertText(format!("\n{prefix}")), cx);
        } else if let Some(command) =
            shortcut_command(&key, meta, mods.control, mods.alt, mods.shift)
        {
            if meta && key == "a" && !self.source_mode {
                self.select_bytes(self.body_start..self.cache.source().len(), cx);
            } else {
                self.command(command, cx);
            }
        } else {
            let action = match key.as_str() {
                "left" => KeyAction::ArrowLeft,
                "right" => KeyAction::ArrowRight,
                "up" => KeyAction::ArrowUp,
                "down" => KeyAction::ArrowDown,
                "home" => KeyAction::Home,
                "end" => KeyAction::End,
                "backspace" => KeyAction::Backspace,
                "delete" => KeyAction::Delete,
                "enter" => KeyAction::Enter,
                _ => return,
            };
            let navigation = matches!(
                action,
                KeyAction::ArrowLeft
                    | KeyAction::ArrowRight
                    | KeyAction::ArrowUp
                    | KeyAction::ArrowDown
                    | KeyAction::Home
                    | KeyAction::End
            );
            if navigation || !self.read_only {
                if !self.source_mode
                    && action == KeyAction::Backspace
                    && self.document.surface.selection_byte().is_none()
                    && self.document.surface.cursor_byte() <= self.body_start
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let effects = self
                    .document
                    .surface
                    .handle_event(HostEvent::Key {
                        action,
                        modifiers: KeyModifiers {
                            shift: mods.shift,
                            control: mods.control,
                            alt: mods.alt,
                            meta,
                        },
                    })
                    .effects;
                if !self.source_mode && self.document.surface.cursor_byte() < self.body_start {
                    self.document
                        .surface
                        .select_click_byte(self.body_start, Default::default(), 1);
                }
                self.finish_effects(effects, cx);
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

fn distance(p: Point<Pixels>, b: Bounds<Pixels>) -> f32 {
    let dx = f32::from((b.left() - p.x).max(p.x - b.right()).max(px(0.0)));
    let dy = f32::from((b.top() - p.y).max(p.y - b.bottom()).max(px(0.0)));
    dy * 10000.0 + dx
}

/// High-priority Markdown keys followed by the standard macOS editing keys.
pub fn shortcut_command(
    key: &str,
    meta: bool,
    control: bool,
    alt: bool,
    shift: bool,
) -> Option<Command> {
    let wrap = |marker: &str| Command::Wrap {
        marker: marker.into(),
    };
    if meta {
        return Some(match (key, shift) {
            ("b", _) => wrap("**"),
            ("i", _) => wrap("*"),
            ("x", true) => wrap("~~"),
            ("h", true) => wrap("=="),
            ("/", _) => Command::ToggleComment,
            ("l", _) => Command::ToggleList(engine::command::ListKind::Task),
            ("d", _) | ("k", true) => Command::DeleteLines,
            ("[", _) => Command::IndentLines {
                outdent: true,
                spaces: 2,
            },
            ("]", _) => Command::IndentLines {
                outdent: false,
                spaces: 2,
            },
            ("z", false) => Command::Undo,
            ("z", true) => Command::Redo,
            ("a", _) => Command::SelectAll,
            ("x", false) => Command::Cut,
            _ => return None,
        });
    }
    if key == "tab" {
        return Some(Command::IndentLines {
            outdent: shift,
            spaces: 2,
        });
    }
    if alt && key == "up" {
        return Some(if shift {
            Command::DuplicateLines { below: false }
        } else {
            Command::MoveLines { down: false }
        });
    }
    if alt && key == "down" {
        return Some(if shift {
            Command::DuplicateLines { below: true }
        } else {
            Command::MoveLines { down: true }
        });
    }
    if control {
        let movement = |step| Command::Move {
            step,
            extend_selection: shift,
        };
        return Some(match key {
            "a" => movement(engine::MoveStep::LineStart),
            "e" => movement(engine::MoveStep::LineEnd),
            "b" => movement(engine::MoveStep::GraphemeLeft),
            "f" => movement(engine::MoveStep::GraphemeRight),
            "p" => movement(engine::MoveStep::LineUp),
            "n" => movement(engine::MoveStep::LineDown),
            "h" => Command::DeleteBackward,
            "d" => Command::DeleteForward,
            "w" => Command::DeleteWordBackward,
            "k" => Command::DeleteToLineEnd,
            "t" => Command::Transpose,
            "o" => Command::OpenLine,
            "y" => Command::Yank,
            _ => return None,
        });
    }
    None
}

impl Render for NativeMarkdownEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_cache();
        self.synchronize_components(window, cx);
        let geometry_entity = cx.entity().downgrade();
        let entity = cx.entity();
        let input_entity = entity.clone();
        let focus = self.focus.clone();
        let theme = editor_theme(self.dark);
        let background = color(theme.background);
        let foreground = color(theme.foreground);
        let mut body_font = gpui::font(theme.font_family.clone());
        body_font.weight = gpui::FontWeight::MEDIUM;
        body_font.fallbacks = Some(gpui::FontFallbacks::from_fonts(
            theme.font_fallbacks.clone(),
        ));
        body_font.features = gpui::FontFeatures(std::sync::Arc::new(theme.font_features.clone()));
        let root_focused = self.focus.is_focused(window);
        // Formatting controls own keyboard input while the editor's selection
        // and revealed inline syntax keep the same geometry underneath them.
        let focused = root_focused
            || self
                .features
                .bubble
                .as_ref()
                .is_some_and(|menu| menu.read(cx).has_focus(window));
        if root_focused && !self.was_focused {
            self.restart_blink(cx);
        }
        if !root_focused && self.was_focused {
            self.slash_event(editor_native::slash::SlashEvent::Blur, cx);
            self.blink_generation = self.blink_generation.wrapping_add(1);
        }
        self.was_focused = root_focused;
        let mut marks = self
            .hooks
            .as_ref()
            .map(|hooks| {
                hooks.marks(
                    self.cache.source(),
                    &self.document.surface,
                    self.change_base.as_deref(),
                )
            })
            .unwrap_or_default();
        marks.extend(self.link_background_marks(window));
        let marks = Rc::new(marks);
        // Inline backgrounds consume the previous painted font metrics before
        // this frame rebuilds the virtual-list hit map.
        self.hits.borrow_mut().clear();
        let overlay = self
            .hooks
            .as_ref()
            .and_then(|hooks| hooks.overlay(&self.document.surface, self.source_mode, window, cx));
        let feature_overlays = self.feature_overlays(window, cx);
        let outside_gutter = if self.features.derived.gutter().visible {
            0.
        } else {
            theme.change_markers.gutter_width
        };
        let rows = list(self.list.clone(), move |index, window, cx| {
            entity.update(cx, |editor, cx| {
                let line_index = editor
                    .features
                    .rows
                    .get(index)
                    .expect("projected source row");
                let element = (|| {
                    if let Some(widget) = editor.feature_widget_row(line_index, cx) {
                        return widget;
                    }
                    if let Some(syntax) = editor.feature_syntax_row(line_index, focused, window, cx)
                    {
                        return syntax;
                    }
                    let theme = editor_theme(editor.dark);
                    let line = editor
                        .cache
                        .line(line_index)
                        .expect("projected source line")
                        .into_owned();
                    let inline_math = line
                        .spans
                        .iter()
                        .filter(|span| {
                            matches!(
                                span.kind,
                                parser::SpanKind::MathText | parser::SpanKind::MathBody
                            )
                        })
                        .map(|span| {
                            (
                                editor
                                    .cache
                                    .slice(span.range.clone())
                                    .unwrap_or_default()
                                    .into_owned(),
                                matches!(span.kind, parser::SpanKind::MathBody),
                            )
                        })
                        .collect::<Vec<_>>();
                    for (tex, display) in inline_math {
                        editor.queue_math(&tex, display, cx);
                    }
                    if !editor.source_mode
                        && matches!(
                            line.line_kind,
                            parser::LineKind::MathOpen
                                | parser::LineKind::MathBody
                                | parser::LineKind::MathClose
                        )
                    {
                        if let Some(block) = math::block_at(&editor.cache, line_index) {
                            let active = focused
                                && (block.range.contains(&editor.document.surface.cursor_byte())
                                    || editor.document.surface.selection_byte().is_some_and(
                                        |selection| {
                                            selection.start < block.range.end
                                                && block.range.start < selection.end
                                        },
                                    ));
                            if !active {
                                if line_index != block.first {
                                    return div().into_any_element();
                                }
                                editor.queue_math(&block.tex, true, cx);
                                let preview = editor
                                    .math
                                    .get(&(block.tex.clone(), true, editor.dark))
                                    .cloned()
                                    .unwrap_or(render_gpui::MathPreview::Loading);
                                let entity = cx.entity();
                                let at = block.range.start;
                                return div()
                                    .w_full()
                                    .child(render_gpui::render_display_math_preview(
                                        preview,
                                        &block.tex,
                                        block.rows as f32 * 24.0,
                                        &theme,
                                    ))
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        entity.update(cx, |editor, cx| {
                                            editor.focus.focus(window, cx);
                                            editor.document.surface.select_click_byte(
                                                at,
                                                Default::default(),
                                                1,
                                            );
                                            cx.notify();
                                        });
                                        cx.stop_propagation();
                                    })
                                    .into_any_element();
                            }
                        }
                    }
                    let range = line.line_range.clone();
                    let active =
                        focused
                            && (range.contains(&editor.document.surface.cursor_byte())
                                || editor.document.surface.selection_byte().is_some_and(
                                    |selection| {
                                        selection.start < range.end && range.start < selection.end
                                    },
                                ));
                    if !editor.source_mode && !active && line.line_kind == parser::LineKind::Image {
                        let source = editor.cache.slice(range.clone()).unwrap_or_default();
                        if let Some(spec) = parser::parse_image(&source)
                            .or_else(|| parser::parse_wiki_image(&source))
                        {
                            if let Some(url) = editor
                                .image_resolver
                                .as_ref()
                                .and_then(|resolve| resolve(&spec.url))
                            {
                                let image_entity = cx.entity();
                                let at = range.start;
                                let alt = spec.alt;
                                return div()
                                    .w_full()
                                    .py(px(6.0))
                                    .child(
                                        gpui::img(url).max_w_full().max_h(px(720.0)).with_fallback(
                                            move || {
                                                div()
                                                    .text_size(px(13.5))
                                                    .child(alt.clone())
                                                    .into_any_element()
                                            },
                                        ),
                                    )
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        image_entity.update(cx, |editor, cx| {
                                            editor.focus.focus(window, cx);
                                            editor.document.surface.select_click_byte(
                                                at,
                                                Default::default(),
                                                1,
                                            );
                                            cx.notify();
                                        });
                                        cx.stop_propagation();
                                    })
                                    .into_any_element();
                            }
                        }
                    }
                    let task_entity = cx.entity();
                    let toggle: Rc<render_gpui::ToggleTaskHandler> = Rc::new(move |byte, _, cx| {
                        task_entity.update(cx, |editor, cx| {
                            let position =
                                editor.document.surface.session.buffer.byte_to_char(byte);
                            editor.command(Command::ToggleTaskAt(position), cx);
                        });
                    });
                    let table_menu: Option<Rc<render_gpui::TableMenuHandler>> =
                        editor.hooks.clone().map(|hooks| {
                            Rc::new(move |point, window: &mut Window, cx: &mut App| {
                                hooks.table_menu(point, window, cx)
                            }) as Rc<render_gpui::TableMenuHandler>
                        });
                    let highlights = editor.visible_find_ranges(range.clone());
                    // Only the block boundaries and this row are needed to decide
                    // fence edges and unmatched math; retain canonical coordinates.
                    let mut parsed = Vec::with_capacity(3);
                    let mut parsed_index = 0;
                    if let Some(block) = editor.cache.block_rows(line_index) {
                        if block.start != line_index {
                            parsed.push(editor.cache.line(block.start).unwrap().into_owned());
                            parsed_index = 1;
                        }
                        parsed.push(line.clone());
                        if block.end - 1 != line_index {
                            parsed.push(editor.cache.line(block.end - 1).unwrap().into_owned());
                        }
                    } else {
                        parsed.push(line.clone());
                    }
                    let arena = text::SourceArena::new();
                    let palette = render_gpui::Palette::from_theme(&theme);
                    let hits = RefCell::new(Vec::new());
                    let selection = editor.document.surface.selection_byte();
                    let preview = |tex: &str, display: bool| {
                        editor
                            .math
                            .get(&(tex.to_string(), display, editor.dark))
                            .cloned()
                            .unwrap_or(render_gpui::MathPreview::Loading)
                    };
                    let callouts = editor.features.derived.callouts();
                    let link_visual = |range: &Range<usize>| {
                        link_visual_for_source(
                            editor
                                .cache
                                .slice(range.clone())
                                .as_deref()
                                .unwrap_or_default(),
                        )
                    };
                    let context = render_gpui::RenderLineContext {
                        content: editor.cache.source_ref(&arena),
                        callout_blocks: Some(&callouts.blocks),
                        callout_body_rows: Some(&callouts.body_rows),
                        cursor: editor.document.surface.cursor_byte(),
                        selection: selection.as_ref(),
                        focused,
                        blink_visible: editor.blink,
                        palette: &palette,
                        highlight_ranges: &highlights,
                        marks: &marks,
                        hovered_link: editor.hovered_link.as_ref(),
                        link_visual_at: Some(&link_visual),
                        hits: Some(&hits),
                        note_dir: editor.note_dir.as_deref(),
                        callout_collapsed_at: None,
                        on_toggle_task: Some(toggle),
                        heading_collapsed_at: None,
                        reading_mode: false,
                        source_mode: editor.source_mode,
                        peek: false,
                        table_source: editor.raw_table_at(range.start),
                        on_table_menu: table_menu,
                        math_preview: Some(&preview),
                    };
                    let element = render_gpui::render_line_with_table_columns(
                        &parsed[parsed_index],
                        &context,
                        None,
                        Some((&parsed, parsed_index)),
                    );
                    let hits = hits.into_inner();
                    editor.hits.borrow_mut().insert(line_index, hits.clone());
                    let element = if let Some(hooks) = &editor.hooks {
                        hooks.decorate_line(
                            &line,
                            element,
                            &hits,
                            &editor.document.surface,
                            window,
                            cx,
                        )
                    } else {
                        element
                    };
                    let composition = editor
                        .document
                        .surface
                        .marked_range_byte()
                        .filter(|marked| marked.start < range.end && range.start < marked.end)
                        .map(|marked| {
                            render_gpui::ime_composition_underline(
                                hits,
                                marked,
                                color(theme.accent),
                            )
                        });
                    div()
                        .relative()
                        .w_full()
                        .child(element)
                        .children(composition)
                        .into_any_element()
                })();
                // Keep the marker rail inside the virtual list's own content
                // mask, while the actual text retains its established origin.
                div()
                    .w_full()
                    .pl(px(outside_gutter))
                    .child(editor.decorate_feature_row(line_index, element, window, cx))
                    .into_any_element()
            })
        })
        .size_full();
        let gutter = self.features.derived.gutter();
        let gutter_rail = gutter.visible.then(|| {
            let has_open = gutter.regions.iter().any(|region| {
                !gutter.folded.contains(&region.range)
                    && self.features.rows.binary_search(&region.line).is_ok()
            });
            let layout = render_gpui::gutter::GutterLayout::measure(
                &theme.gutter,
                gutter.source_lines,
                has_open,
                8.,
                window,
            );
            let geometry = self.features.gutter_bounds.clone();
            let border = color(theme.gutter.border);
            canvas(
                |bounds, _, _| bounds,
                move |bounds, _, window, _| {
                    *geometry.borrow_mut() = Some(bounds);
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            gpui::point(bounds.right() - px(1.), bounds.top()),
                            size(px(1.), bounds.size.height),
                        ),
                        border,
                    ));
                },
            )
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(px(layout.width()))
        });
        if !gutter.visible {
            *self.features.gutter_bounds.borrow_mut() = None;
        }
        let blank_change_gutter = (!gutter.visible).then(|| {
            div()
                .absolute()
                .left(px(-outside_gutter))
                .top_0()
                .bottom_0()
                .w(px(outside_gutter))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|editor, _, window, cx| {
                        editor.focus.focus(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }),
                )
        });
        div()
            .id("native-markdown-editor")
            .relative()
            .size_full()
            .min_w_0()
            .track_focus(&self.focus)
            .key_context("NativeMarkdownEditor")
            .bg(background)
            .text_color(foreground)
            .font(body_font)
            .text_size(px(15.0))
            .line_height(px(24.0))
            .css_letter_spacing(px(0.13))
            .cursor(if self.hovered_link.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, event: &gpui::MouseDownEvent, window, cx| {
                    let was_focused = editor.focus.is_focused(window);
                    editor.focus.focus(window, cx);
                    if editor
                        .gutter_bounds()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    if let Some(byte) = editor.byte_at(event.position, true) {
                        if !editor.source_mode && !event.modifiers.modified() {
                            if let Some((range, link)) = link_at(&editor.cache, byte) {
                                let caret = editor.document.surface.cursor_byte();
                                let editing = !editor.read_only
                                    && was_focused
                                    && range.start <= caret
                                    && caret <= range.end;
                                if !editing {
                                    cx.emit(NativeEditorEvent::Link(link));
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                        }
                        editor.document.surface.select_click_byte(
                            byte,
                            KeyModifiers {
                                shift: event.modifiers.shift,
                                ..Default::default()
                            },
                            event.click_count,
                        );
                        editor.dragging = true;
                        editor.slash_event(editor_native::slash::SlashEvent::Selection, cx);
                        editor.restart_blink(cx);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|editor, event: &gpui::MouseMoveEvent, window, cx| {
                    if editor.dragging && event.pressed_button == Some(MouseButton::Left) {
                        if let Some(byte) = editor.byte_at(event.position, true) {
                            editor.document.surface.drag_to_byte(byte);
                            editor.slash_event(editor_native::slash::SlashEvent::Selection, cx);
                            cx.notify();
                        }
                    } else {
                        let hovered = editor
                            .byte_at(event.position, false)
                            .and_then(|byte| link_at(&editor.cache, byte))
                            .and_then(|(range, _)| {
                                let caret = editor.document.surface.cursor_byte();
                                let editing = !editor.read_only
                                    && editor.focus.is_focused(window)
                                    && range.start <= caret
                                    && caret <= range.end;
                                (!editor.source_mode && !editing).then_some(range)
                            });
                        if editor.hovered_link != hovered {
                            editor.hovered_link = hovered;
                            cx.notify();
                        }
                    }
                }),
            )
            .on_hover(cx.listener(|editor, hovered, _, cx| {
                if !hovered && editor.hovered_link.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _, _, cx| {
                    editor.dragging = false;
                    editor.document.surface.finish_drag();
                    cx.notify();
                }),
            )
            .children(blank_change_gutter)
            .child(
                div()
                    .absolute()
                    .left(px(-outside_gutter))
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .overflow_hidden()
                    .child(rows),
            )
            .children(gutter_rail)
            .children(overlay)
            .children(feature_overlays)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        let _ = geometry_entity.update(cx, |editor, cx| {
                            editor.sync_feature_geometry(bounds, window, cx)
                        });
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input_entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}

fn link_at(cache: &DocumentCache, byte: usize) -> Option<(Range<usize>, String)> {
    let line = cache.line(cache.line_index(byte)?)?;
    let span = line.spans.iter().find(|span| {
        span.range.contains(&byte)
            && matches!(
                span.kind,
                parser::SpanKind::WikiText
                    | parser::SpanKind::LinkText
                    | parser::SpanKind::LinkUrl
                    | parser::SpanKind::BareLink
                    | parser::SpanKind::BareLinkBold
                    | parser::SpanKind::BareLinkItalic
                    | parser::SpanKind::BareLinkStrike
            )
    })?;
    let source = cache.slice(span.parent.clone())?;
    Some((span.parent.clone(), link_target(&source)?))
}

fn link_target(source: &str) -> Option<String> {
    if source.starts_with("[[") {
        Some(
            source
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split('|')
                .next()?
                .to_string(),
        )
    } else if let Some((_, target)) = source.rsplit_once("](") {
        Some(target.trim_end_matches(')').to_string())
    } else {
        parser::gfm_bare_autolink_target(source)
    }
}

fn link_visual_for_source(source: &str) -> render_gpui::LinkVisualState {
    match link_target(source) {
        Some(target)
            if target.to_ascii_lowercase().starts_with("https://")
                || target.to_ascii_lowercase().starts_with("http://") =>
        {
            render_gpui::LinkVisualState::External
        }
        Some(_) => render_gpui::LinkVisualState::InternalResolved,
        None => render_gpui::LinkVisualState::Unknown,
    }
}

#[cfg(test)]
mod link_visual_tests {
    use super::*;
    #[test]
    fn external_arrow_matches_web_destination_instead_of_markdown_syntax() {
        for source in [
            "[relative](sources.md)",
            "[up](../README.md#section)",
            "[anchor](#section)",
            "[[note]]",
        ] {
            assert_eq!(
                link_visual_for_source(source),
                render_gpui::LinkVisualState::InternalResolved,
                "{source}"
            );
        }
        for source in [
            "[Web](https://example.com)",
            "http://localhost:5173",
            "[Web](HTTP://localhost:5173)",
        ] {
            assert_eq!(
                link_visual_for_source(source),
                render_gpui::LinkVisualState::External,
                "{source}"
            );
        }
    }
}

impl EntityInputHandler for NativeMarkdownEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let len = self.document.surface.len_utf16();
        let range_clamped = range.start.min(len)..range.end.min(len);
        *adjusted = Some(range_clamped.clone());
        Some(self.document.surface.text_for_utf16(range_clamped))
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.document.surface.selection_utf16();
        Some(UTF16Selection { range, reversed })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.document.surface.marked_range_utf16()
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let effects = self.document.unmark();
        self.finish_effects(effects, cx);
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.input_text(range, text, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.input_marked(range, text, selection, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let byte = self.document.surface.utf16_to_byte(range.end);
        let hits = self.hits.borrow();
        hits.values()
            .flat_map(|hits| render_gpui::painted_chunks(hits))
            .min_by_key(|(hit, _)| {
                if byte < hit.byte_range.start {
                    hit.byte_range.start - byte
                } else {
                    byte.saturating_sub(hit.byte_range.end)
                }
            })
            .and_then(|(hit, _)| {
                Some(Bounds {
                    origin: hit
                        .layout
                        .position_for_index(hit.layout_index_for_source_byte(byte))?,
                    size: size(px(1.0), hit.layout.line_height()),
                })
            })
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.byte_at(point, true)
            .map(|byte| self.document.surface.byte_to_utf16(byte))
    }
}

fn color(c: scene::Color) -> gpui::Hsla {
    gpui::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

/// Match physical-row text in canonical byte coordinates. Cross-line queries
/// use the published full index instead of this bounded path.
#[cfg(test)]
fn row_search_ranges(
    matcher: &text::search::SearchMatcher,
    content: &str,
    range: Range<usize>,
) -> Vec<Range<usize>> {
    matcher
        .ranges(&content[range.clone()])
        .into_iter()
        .map(|matched| range.start + matched.start..range.start + matched.end)
        .collect()
}

#[cfg(test)]
mod search_row_tests {
    use super::*;

    #[test]
    fn visible_literal_highlights_equal_the_full_index_after_unicode_edits() {
        let mut source = "# Title\n日本語 line LINE\nother line\n".to_owned();
        let matcher = text::search::SearchMatcher::compile("line", Default::default()).unwrap();
        for prefix in ["", "前", "😀", "x"] {
            source.insert_str(0, prefix);
            let expected = matcher.ranges(&source);
            for row in parser::parse_document(&source) {
                let range = row.line_range;
                let local = row_search_ranges(&matcher, &source, range.clone());
                let full: Vec<_> = expected
                    .iter()
                    .filter(|matched| range.start <= matched.start && matched.end <= range.end)
                    .cloned()
                    .collect();
                assert_eq!(local, full);
            }
        }
    }
}
