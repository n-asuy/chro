//! The prose layout of Markdown and text (the mock's `proseEditor`, the
//! desktop's live-preview editor): the title that renames the file, the
//! frontmatter properties, and the body where each line renders until it is
//! tapped, then edits as its Markdown source. The lines of a diagram render as
//! one. The properties' code button swaps to the source layout, the whole file
//! in the code editor.
use super::document::{Document, Phase, DEFAULT_FONT_SIZE};
use super::text_view::{Layout, TextView};
use super::{editor_status, file_nav_bar, tool_button};
use crate::bridge::diagram::{
    DiagramAppearance, DiagramFailure, DiagramRenderer, DiagramRequest, Outcome,
};
use crate::screens::dock::Panels;
use crate::services::files::file_name;
use crate::services::prose::{
    diagram_blocks, join_line, occurrences, rendered_text, split_line, toggle_task, DiagramBlock,
    Frontmatter, FrontmatterProperty, FrontmatterValue, ProseBlock, ProseInline,
};
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{
    Appearance, TextStyle, TextStyled, Theme, ThemeExt, MONO_FAMILY, NATURAL_LINE_HEIGHT,
};
use crate::ui::search_field::bare_input;
use crate::ui::text_area::TextArea;
use crate::ui::text_input::TextInput;
use crate::ui::{icon, icon_button};
use gpui::{
    div, img, prelude::*, px, rgb, rgba, AnyElement, App, Context, ElementId, Entity, FontStyle,
    FontWeight, HighlightStyle, Hsla, InteractiveText, IntoElement, ScrollHandle, SharedString,
    StrikethroughStyle, StyledText, Subscription, Task, Window,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// The editor's line height multiple when the desktop's preference is unknown.
const CHANGED_BAR: u32 = 0x2EA043;
const TARGET_TINT: u32 = 0x0C6CBE;
const FIND_MATCH: u32 = 0xFACC15;
const FIND_CURRENT: u32 = 0xF97316;

/// What the body shows on one row: a line, or the lines of a diagram drawn as one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Line(usize),
    Diagram(DiagramBlock),
}

impl Row {
    /// Its first line.
    fn first(&self) -> usize {
        match self {
            Self::Line(index) => *index,
            Self::Diagram(block) => block.lines.start,
        }
    }
}

/// The body's rows from `start`: a diagram shows its lines while one is
/// edited or holds the current find match.
pub(crate) fn rows(lines: &[String], start: usize, shown: &[usize]) -> Vec<Row> {
    let mut blocks = diagram_blocks(lines, start)
        .into_iter()
        .filter(|block| !shown.iter().any(|line| block.lines.contains(line)))
        .peekable();
    let mut rows = Vec::new();
    let mut index = start;
    while index < lines.len() {
        match blocks.peek() {
            Some(block) if block.lines.start == index => {
                index = block.lines.end;
                rows.push(Row::Diagram(blocks.next().expect("peeked")));
            }
            _ => {
                rows.push(Row::Line(index));
                index += 1;
            }
        }
    }
    rows
}

/// Find's matches in the rendered body lines, as (line, count).
pub(crate) fn find_matches(lines: &[String], start: usize, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    lines
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(|(index, line)| {
            let count = occurrences(&rendered_text(line), query).len();
            (count > 0).then_some((index, count))
        })
        .collect()
}

/// The line of the current match and its index among that line's matches.
pub(crate) fn current_match(matches: &[(usize, usize)], index: usize) -> Option<(usize, usize)> {
    let total: usize = matches.iter().map(|(_, count)| count).sum();
    if total == 0 {
        return None;
    }
    let mut remaining = index % total;
    for (line, count) in matches {
        if remaining < *count {
            return Some((*line, remaining));
        }
        remaining -= count;
    }
    None
}

/// The characters of line `line` of `text`.
pub(crate) fn line_chars(text: &str, line: usize) -> Range<usize> {
    let mut start = 0;
    for (index, content) in text.split('\n').enumerate() {
        let length = content.chars().count();
        if index == line {
            return start..start + length;
        }
        start += length + 1;
    }
    start..start
}

/// files-editor.tsx `commitTitleChange`'s target: the same folder and
/// extension under the typed stem.
pub(crate) fn renamed(path: &str, stem: &str) -> String {
    let (folder, name) = match path.rfind('/') {
        Some(slash) => (&path[..=slash], &path[slash + 1..]),
        None => ("", path),
    };
    let extension = name
        .rfind('.')
        .filter(|dot| *dot > 0)
        .map(|dot| &name[dot..]);
    format!("{folder}{stem}{}", extension.unwrap_or(""))
}

fn stem(path: &str) -> &str {
    let name = file_name(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// Overlapping highlights merged into runs that do not overlap.
fn merged(mut ranges: Vec<(Range<usize>, HighlightStyle)>) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = ranges.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    ranges.retain(|(r, _)| !r.is_empty());
    cuts.windows(2)
        .filter_map(|pair| {
            let piece = pair[0]..pair[1];
            let style = ranges
                .iter()
                .filter(|(r, _)| r.start <= piece.start && piece.end <= r.end)
                .fold(None, |style: Option<HighlightStyle>, (_, s)| {
                    Some(style.map_or(*s, |base| base.highlight(*s)))
                })?;
            Some((piece, style))
        })
        .collect()
}

/// What a link of a rendered line opens.
#[derive(Clone, Debug)]
enum LinkTarget {
    Note(String),
    Web(String),
}

/// A line's inline Markdown as text and runs.
struct Rendered {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    mono: Vec<(Range<usize>, SharedString)>,
    links: Vec<(Range<usize>, LinkTarget)>,
}

struct Paint {
    color: Hsla,
    weight: f32,
    strike: bool,
    muted: Hsla,
    blue: Hsla,
}

fn render_inline(text: &str, paint: &Paint, find: Option<(&str, Option<usize>)>) -> Rendered {
    let mut out = Rendered {
        text: String::new(),
        highlights: Vec::new(),
        mono: Vec::new(),
        links: Vec::new(),
    };
    for span in ProseInline::parse(text) {
        let start = out.text.len();
        out.text.push_str(&span.shown());
        let range = start..out.text.len();
        let mut style = HighlightStyle::default();
        match &span {
            ProseInline::Text(_) => {}
            ProseInline::Code(_) => {
                style.background_color = Some(paint.muted);
                out.mono.push((range.clone(), MONO_FAMILY.into()));
            }
            ProseInline::Bold(_) => style.font_weight = Some(FontWeight(paint.weight.max(700.))),
            ProseInline::Italic(_) => style.font_style = Some(FontStyle::Italic),
            ProseInline::Strike(_) => {
                style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(paint.color),
                })
            }
            ProseInline::Highlight(_) => {
                let mut yellow: Hsla = rgb(FIND_MATCH).into();
                yellow.a = 0.45;
                style.background_color = Some(yellow);
            }
            ProseInline::Wikilink { target, .. } => {
                style.color = Some(paint.blue);
                out.links
                    .push((range.clone(), LinkTarget::Note(target.clone())));
            }
            ProseInline::Link { url, .. } | ProseInline::Url(url) => {
                style.color = Some(paint.blue);
                out.links
                    .push((range.clone(), LinkTarget::Web(url.clone())));
            }
        }
        if paint.strike {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(paint.color),
            });
        }
        out.highlights.push((range, style));
    }
    if out.text.is_empty() {
        out.text.push(' ');
    }
    if let Some((query, current)) = find {
        for (index, found) in occurrences(&out.text, query).into_iter().enumerate() {
            let (hex, alpha) = if Some(index) == current {
                (FIND_CURRENT, 0.55)
            } else {
                (FIND_MATCH, 0.45)
            };
            let mut ground: Hsla = rgb(hex).into();
            ground.a = alpha;
            out.highlights.push((
                found,
                HighlightStyle {
                    background_color: Some(ground),
                    ..Default::default()
                },
            ));
        }
    }
    out.highlights = merged(out.highlights);
    out
}

/// The line being edited: its source in a growing field.
struct Editing {
    line: usize,
    field: Entity<TextArea>,
    _blur: Subscription,
}

#[derive(Clone)]
enum DiagramState {
    Drawing,
    Drawn(std::sync::Arc<gpui::Image>, f64, f64),
    Failed(String),
}

pub struct ProseFileScreen {
    panels: Rc<Panels>,
    location: FileLocation,
    document: Entity<Document>,
    title: Entity<TextArea>,
    /// Leaving the title renames the file; made at the first render (it needs the window).
    title_blur: Option<Subscription>,
    title_error: Option<String>,
    collapsed: bool,
    source: Option<Entity<TextView>>,
    editing: Option<Editing>,
    find: Option<Entity<TextInput>>,
    find_query: String,
    find_index: usize,
    scroll: ScrollHandle,
    /// Set by a link's tap so the line under it does not start editing.
    link_tapped: Rc<Cell<bool>>,
    /// The opened-at line is scrolled to once.
    revealed: bool,
    diagrams: HashMap<String, DiagramState>,
    drawing: Vec<Task<()>>,
}

impl ProseFileScreen {
    pub fn new(panels: Rc<Panels>, location: FileLocation, cx: &mut Context<Self>) -> Self {
        let document = cx.new(|cx| Document::new(panels.clone(), location.clone(), cx));
        cx.observe(&document, |_, _, cx| cx.notify()).detach();
        // The text area takes its font from the 20pt title around it.
        let title = TextArea::build(cx);
        let weak = cx.entity().downgrade();
        title.update(cx, |field, cx| {
            field.set_content(stem(&location.path).to_owned(), cx);
            // Return (a typed new line) commits the title. Defer mutating `title`
            // until the active `EntityInputHandler` lease on `title` finishes.
            field.set_on_change(move |content, window, cx| {
                if content.contains('\n') {
                    let typed = content.replace('\n', "");
                    weak.update(cx, |_, cx| {
                        cx.defer_in(window, move |this, window, cx| {
                            this.title
                                .update(cx, |field, cx| field.set_content(typed, cx));
                            this.rename(window, cx);
                        });
                    })
                    .ok();
                }
            });
        });
        Self {
            panels,
            location,
            document,
            title,
            title_blur: None,
            title_error: None,
            collapsed: false,
            source: None,
            editing: None,
            find: None,
            find_query: String::new(),
            find_index: 0,
            scroll: ScrollHandle::new(),
            link_tapped: Rc::new(Cell::new(false)),
            revealed: false,
            diagrams: HashMap::new(),
            drawing: Vec::new(),
        }
    }

    fn lines(&self, cx: &App) -> Vec<String> {
        self.document
            .read(cx)
            .text()
            .split('\n')
            .map(str::to_owned)
            .collect()
    }

    fn can_rename(&self) -> bool {
        self.location.session_id.is_none()
    }

    /// files-editor.tsx `commitTitleChange`: required, unchanged is a no-op,
    /// else save pending edits and rename the file.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_rename() || !self.document.read(cx).is_editable() {
            return;
        }
        let typed = self.title.read(cx).content().trim().to_owned();
        let current = stem(&self.location.path).to_owned();
        if typed.is_empty() {
            self.title_error = Some("Title is required".into());
            self.title
                .update(cx, |field, cx| field.set_content(current, cx));
            return cx.notify();
        }
        if typed == current {
            self.title_error = None;
            return cx.notify();
        }
        let target = renamed(&self.location.path, &typed);
        let flush = self.document.update(cx, |document, cx| document.flush(cx));
        let (panels, location) = (self.panels.clone(), self.location.clone());
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            flush.await;
            let renamed = panels
                .files
                .rename(&location.project_id, &location.path, &target)
                .await;
            match renamed {
                Ok(()) => {
                    let route = PanelRoute::File(FileLocation {
                        path: target,
                        session_id: None,
                        line: None,
                        ..location
                    });
                    handle
                        .update(cx, |_, window, cx| panels.replace_top(route, window, cx))
                        .ok();
                }
                Err(error) => {
                    this.update(cx, |this, cx| {
                        let message = if error.message.is_empty() {
                            "Failed to rename file".to_owned()
                        } else {
                            error.message
                        };
                        this.title_error = Some(message);
                        let current = stem(&this.location.path).to_owned();
                        this.title
                            .update(cx, |field, cx| field.set_content(current, cx));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.find_query.clear();
            return cx.notify();
        }
        let input = bare_input("Find...", cx);
        cx.observe(&input, |this, input, cx| {
            let query = input.read(cx).content().to_owned();
            if this.find_query != query {
                this.find_query = query;
                this.find_index = 0;
                this.reveal_match(cx);
                cx.notify();
            }
        })
        .detach();
        let weak = cx.entity().downgrade();
        input.update(cx, |input, _| {
            input.set_on_submit(move |_, _, cx| {
                weak.update(cx, |this, cx| this.step(1, cx)).ok();
            })
        });
        window.focus(&input.read(cx).focus_handle(), cx);
        window.request_virtual_keyboard();
        self.find = Some(input);
        cx.notify();
    }

    fn step(&mut self, delta: i64, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let start = Frontmatter::parse(&lines).body_start;
        let total: usize = find_matches(&lines, start, &self.find_query)
            .iter()
            .map(|(_, count)| count)
            .sum();
        if total == 0 {
            return;
        }
        self.find_index = (self.find_index as i64 + delta).rem_euclid(total as i64) as usize;
        self.reveal_match(cx);
        cx.notify();
    }

    fn current_find_line(&self, lines: &[String], start: usize) -> Option<(usize, usize)> {
        self.find.as_ref()?;
        current_match(
            &find_matches(lines, start, &self.find_query),
            self.find_index,
        )
    }

    /// Scrolls the row of the current match into view.
    fn reveal_match(&mut self, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let start = Frontmatter::parse(&lines).body_start;
        if let Some((line, _)) = self.current_find_line(&lines, start) {
            self.scroll_to_line(&lines, start, line);
        }
    }

    fn scroll_to_line(&self, lines: &[String], start: usize, line: usize) {
        let shown = self.shown_lines(lines, start);
        let rows = rows(lines, start, &shown);
        if let Some(position) = rows.iter().rposition(|row| row.first() <= line) {
            // The first child is the title and the properties.
            self.scroll.scroll_to_item(position + 1);
        }
    }

    /// Lines a diagram shows as source: the edited one and the current match.
    fn shown_lines(&self, lines: &[String], start: usize) -> Vec<usize> {
        self.editing
            .iter()
            .map(|e| e.line)
            .chain(self.current_find_line(lines, start).map(|(line, _)| line))
            .collect()
    }

    fn begin_edit(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.document.read(cx).is_editable() {
            return;
        }
        let lines = self.lines(cx);
        let Some(text) = lines.get(line).cloned() else {
            return;
        };
        let field = TextArea::build(cx);
        let weak = cx.entity().downgrade();
        field.update(cx, |field, cx| {
            field.set_content(text, cx);
            field.set_on_change(move |content, window, cx| {
                let content = content.to_owned();
                weak.update(cx, |this, cx| this.line_changed(content, window, cx))
                    .ok();
            });
        });
        let focus = field.read(cx).focus_handle();
        let blur = cx.on_blur(&focus, window, |this, _, cx| {
            this.editing = None;
            cx.notify();
        });
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        self.editing = Some(Editing {
            line,
            field,
            _blur: blur,
        });
        cx.notify();
    }

    /// The field's text: a new line splits the line (Return), else the line
    /// takes the text.
    fn line_changed(&mut self, content: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.editing.as_ref().map(|e| e.line) else {
            return;
        };
        let text = self.document.read(cx).text();
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        if line >= lines.len() {
            return;
        }
        match content.find('\n') {
            Some(at) => {
                let offset = content[..at].chars().count();
                lines[line] = content.replacen('\n', "", 1);
                let split = split_line(&lines, line, offset);
                let joined = split.lines.join("\n");
                let all = 0..text.chars().count();
                self.document
                    .update(cx, |document, cx| document.edit(all, &joined, cx));
                self.begin_edit(split.line, window, cx);
            }
            None => {
                let range = line_chars(&text, line);
                if text.split('\n').nth(line) != Some(content.as_str()) {
                    self.document
                        .update(cx, |document, cx| document.edit(range, &content, cx));
                }
            }
        }
    }

    /// Backspace on an empty line joins it onto the previous one (the field
    /// reports no key at the start of a line with text).
    fn join_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.editing.as_ref().map(|e| e.line) else {
            return;
        };
        let lines = self.lines(cx);
        let start = Frontmatter::parse(&lines).body_start;
        if line <= start {
            return;
        }
        let joined = join_line(&lines, line);
        let all = 0..self.document.read(cx).text().chars().count();
        let text = joined.lines.join("\n");
        self.document
            .update(cx, |document, cx| document.edit(all, &text, cx));
        self.begin_edit(joined.line, window, cx);
    }

    fn toggle_task(&mut self, line: usize, cx: &mut Context<Self>) {
        let text = self.document.read(cx).text();
        let Some(current) = text.split('\n').nth(line) else {
            return;
        };
        let toggled = toggle_task(current);
        let range = line_chars(&text, line);
        self.document
            .update(cx, |document, cx| document.edit(range, &toggled, cx));
    }

    fn write_properties(&mut self, properties: &[FrontmatterProperty], cx: &mut Context<Self>) {
        let text = self.document.read(cx).text();
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let written = Frontmatter::write(properties, &lines).join("\n");
        let all = 0..text.chars().count();
        self.document
            .update(cx, |document, cx| document.edit(all, &written, cx));
    }

    fn update_property(&mut self, key: &str, value: FrontmatterValue, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let mut properties = Frontmatter::parse(&lines).properties;
        if let Some(property) = properties.iter_mut().find(|p| p.key == key) {
            if property.value != value {
                property.value = value;
                self.write_properties(&properties, cx);
            }
        }
    }

    fn open_link(&mut self, target: LinkTarget, window: &Window, cx: &mut Context<Self>) {
        match target {
            LinkTarget::Web(url) => cx.open_url(&url),
            LinkTarget::Note(name) => {
                let (panels, location) = (self.panels.clone(), self.location.clone());
                let scope = self.document.read(cx).scope.clone();
                let handle = window.window_handle();
                cx.spawn(async move |_, cx| {
                    let Some(scope) = scope else { return };
                    if let Ok(Some(path)) = panels.editor.resolve(&name, &scope).await {
                        let opened = FileLocation {
                            path,
                            line: None,
                            ..location
                        };
                        handle
                            .update(cx, |_, window, cx| panels.open_file(opened, window, cx))
                            .ok();
                    }
                })
                .detach();
            }
        }
    }

    fn diagram(&mut self, source: &str, cx: &mut Context<Self>) -> DiagramState {
        if let Some(state) = self.diagrams.get(source) {
            return state.clone();
        }
        let appearance = match cx.global::<Theme>().appearance {
            Appearance::Light => DiagramAppearance::Light,
            Appearance::Dark => DiagramAppearance::Dark,
        };
        let request = DiagramRequest {
            source: source.to_owned(),
            appearance,
        };
        let renderer = DiagramRenderer::shared(cx);
        let drawn = renderer.update(cx, |renderer, cx| {
            renderer.diagram(request, Rc::new(|_: &App| 0.), cx)
        });
        let key = source.to_owned();
        self.drawing.push(cx.spawn(async move |this, cx| {
            let outcome: Outcome = drawn.await;
            this.update(cx, |this, cx| {
                let state = match outcome {
                    Ok(diagram) => match diagram.image(3.) {
                        Ok(image) => DiagramState::Drawn(image, diagram.width, diagram.height),
                        Err(_) => DiagramState::Failed("Failed to render diagram".into()),
                    },
                    Err(DiagramFailure::Invalid(message)) => DiagramState::Failed(
                        message.unwrap_or_else(|| "Invalid mermaid syntax".into()),
                    ),
                    Err(DiagramFailure::Unresponsive) => {
                        DiagramState::Failed("Failed to render diagram".into())
                    }
                };
                this.diagrams.insert(key, state);
                cx.notify();
            })
            .ok();
        }));
        self.diagrams
            .insert(source.to_owned(), DiagramState::Drawing);
        DiagramState::Drawing
    }
}

/// `.props`: the collapsible header, one row per property, the code button.
impl ProseFileScreen {
    fn properties(
        &mut self,
        properties: &[FrontmatterProperty],
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let collapsed = self.collapsed;
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .id("properties-toggle")
                    .flex_1()
                    .min_h(px(44.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .text_color(p.t300)
                    .child(icon(
                        if collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        15.,
                        p.t300,
                    ))
                    .child(
                        div()
                            .text_style(TextStyle::new(12.5).weight(500.))
                            .child("Properties"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collapsed = !this.collapsed;
                        cx.notify();
                    })),
            )
            .child(tool_button(
                "switch-to-source",
                "code",
                16.,
                cx,
                cx.listener(|this, _, _, cx| this.show_source(true, cx)),
            ));
        let mut block = div().flex().flex_col().child(header);
        if !collapsed {
            for (index, property) in properties.iter().enumerate() {
                block = block.child(self.property_row(index, property, editable, cx));
            }
        }
        block.into_any_element()
    }

    fn property_row(
        &mut self,
        index: usize,
        property: &FrontmatterProperty,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut faint = p.t300;
        faint.a *= 0.6;
        let key = property.key.clone();
        let value: AnyElement = match &property.value {
            FrontmatterValue::Checkbox(on) => {
                let on = *on;
                let key = key.clone();
                div()
                    .id(ElementId::NamedInteger(
                        "property-check".into(),
                        index as u64,
                    ))
                    .w(px(44.))
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .child(checkbox(on, 22., 13., 4., p.border, 1., cx))
                    .when(editable, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.update_property(&key, FrontmatterValue::Checkbox(!on), cx)
                        }))
                    })
                    .into_any_element()
            }
            FrontmatterValue::Tags(tags) => {
                let mut chips = div().flex().flex_row().flex_wrap().gap(px(4.)).py(px(4.));
                for (position, tag) in tags.iter().enumerate() {
                    let (key, tags) = (key.clone(), tags.clone());
                    chips = chips.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .pl(px(6.))
                            .rounded(px(4.))
                            .bg(p.muted)
                            .child(
                                div()
                                    .text_style(TextStyle::new(12.))
                                    .text_color(p.fg)
                                    .child(tag.clone()),
                            )
                            .child(
                                div()
                                    .id(ElementId::NamedInteger(
                                        format!("remove-tag-{index}").into(),
                                        position as u64,
                                    ))
                                    .w(px(24.))
                                    .h(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon("x", 11., p.t300))
                                    .when(editable, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            let kept = tags
                                                .iter()
                                                .enumerate()
                                                .filter(|(i, _)| *i != position)
                                                .map(|(_, t)| t.clone())
                                                .collect();
                                            this.update_property(
                                                &key,
                                                FrontmatterValue::Tags(kept),
                                                cx,
                                            )
                                        }))
                                    }),
                            ),
                    );
                }
                chips.into_any_element()
            }
            FrontmatterValue::Nested(text) => div()
                .py(px(4.))
                .text_style(TextStyle::new(12.).mono())
                .text_color(p.t300)
                .child(text.clone())
                .into_any_element(),
            other => {
                let shown = other.display();
                let empty = shown.is_empty();
                let number = matches!(other, FrontmatterValue::Number(_));
                let mut color = p.t300;
                if empty {
                    color.a *= 0.6;
                }
                div()
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .text_style(TextStyle::new(13.5))
                    .text_color(color)
                    .when(empty && !number, |d| d.italic())
                    .child(match (empty, number) {
                        (true, true) => "0".to_owned(),
                        (true, false) => "Empty".to_owned(),
                        _ => shown,
                    })
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(6.))
            .p(px(4.))
            .min_h(px(44.))
            .bg(p.bg)
            .child(
                div()
                    .w(px(32.))
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(property.value.kind().icon(), 15., faint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_style(TextStyle::new(12.5).weight(500.))
                            .text_color(p.fg)
                            .child(key),
                    )
                    .child(value),
            )
    }

    fn show_source(&mut self, on: bool, cx: &mut Context<Self>) {
        self.editing = None;
        self.source = on.then(|| {
            let document = self.document.clone();
            cx.new(|cx| TextView::new(document, Layout::Code, DEFAULT_FONT_SIZE - 2., None, cx))
        });
        if let Some(view) = &self.source {
            cx.observe(view, |_, _, cx| cx.notify()).detach();
        }
        cx.notify();
    }

    fn title_field(
        &mut self,
        editable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.title_blur.is_none() {
            let focus = self.title.read(cx).focus_handle();
            self.title_blur =
                Some(cx.on_blur(&focus, window, |this, window, cx| this.rename(window, cx)));
        }
        let p = cx.palette().clone();
        let focused = self.title.read(cx).focus_handle().is_focused(window);
        let rule = if self.title_error.is_some() {
            p.destructive
        } else if focused {
            rgb(0x299AD6).into()
        } else {
            gpui::transparent_black()
        };
        let color = if self.title_error.is_some() {
            p.destructive
        } else {
            p.fg
        };
        let field: AnyElement = if self.can_rename() && editable {
            self.title.clone().into_any_element()
        } else {
            div()
                .child(stem(&self.location.path).to_owned())
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .py(px(2.))
                    .border_b_1()
                    .border_color(rule)
                    .text_style(TextStyle::new(20.).weight(600.))
                    .text_color(color)
                    .child(field),
            )
            .children(self.title_error.clone().map(|error| {
                div()
                    .text_style(TextStyle::new(12.))
                    .text_color(p.destructive)
                    .child(error)
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self,
        index: usize,
        text: &str,
        changed: bool,
        current: Option<usize>,
        size: f32,
        line_height: f32,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let row_height = size * line_height;
        let content: AnyElement = match &self.editing {
            Some(editing) if editing.line == index => div()
                .w_full()
                .text_style(TextStyle::new(size).line_height(line_height))
                .text_color(p.fg)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    let empty = this
                        .editing
                        .as_ref()
                        .is_some_and(|e| e.field.read(cx).content().is_empty());
                    if event.keystroke.key == "backspace" && empty {
                        this.join_empty(window, cx);
                    }
                }))
                .child(editing.field.clone())
                .into_any_element(),
            _ => self.rendered_line(index, text, current, size, line_height, cx),
        };
        let mut tint: Hsla = rgb(TARGET_TINT).into();
        tint.a = 0.08;
        let mut bar: Hsla = rgb(CHANGED_BAR).into();
        bar.a = 0.5;
        let is_target = self.location.line == Some(index as u32 + 1);
        let tapped = self.link_tapped.clone();
        div()
            .id(ElementId::NamedInteger("prose-line".into(), index as u64))
            // Rows keep their height in the scrolling column (an empty line is one line tall).
            .flex_none()
            .relative()
            .w_full()
            .min_h(px(row_height))
            .when(is_target, |d| d.bg(tint))
            .when(changed, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-3.))
                        .top(px(7.))
                        .bottom(px(7.))
                        .w(px(3.))
                        .bg(bar),
                )
            })
            .child(content)
            .when(editable, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    if tapped.replace(false) {
                        return;
                    }
                    if this.editing.as_ref().map(|e| e.line) != Some(index) {
                        this.begin_edit(index, window, cx);
                    }
                }))
            })
            .into_any_element()
    }

    fn rendered_line(
        &mut self,
        index: usize,
        text: &str,
        current: Option<usize>,
        size: f32,
        line_height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let blue: Hsla = rgb(0x2563EB).into();
        let find = self
            .find
            .as_ref()
            .filter(|_| !self.find_query.is_empty())
            .map(|_| (self.find_query.as_str(), current));
        let block = ProseBlock::parse(text);
        let (scale, weight, color, strike) = match &block {
            ProseBlock::Heading { level: 1, .. } => (1.85, 700., p.fg, false),
            ProseBlock::Heading { .. } => (1.45, 600., p.fg, false),
            ProseBlock::Task { checked: true, .. } => (1., 400., p.t300, true),
            _ => (1., 400., p.fg, false),
        };
        let paint = Paint {
            color,
            weight,
            strike,
            muted: p.muted,
            blue,
        };
        let rendered = render_inline(block.text(), &paint, find);
        let text_element = self.text_element(index, rendered, cx);
        let text_size = size * scale;
        let body = |line: f32| {
            div()
                .min_w_0()
                .flex_1()
                .text_style(TextStyle::new(text_size).weight(weight).line_height(line))
                .text_color(color)
                .child(text_element)
        };
        match block {
            ProseBlock::Heading { level, .. } => {
                let (top, bottom) = if level == 1 { (0.3, 0.2) } else { (0.4, 0.1) };
                div()
                    .pt(px(text_size * top))
                    .pb(px(text_size * bottom))
                    .flex()
                    .child(body(NATURAL_LINE_HEIGHT))
                    .into_any_element()
            }
            ProseBlock::Task { checked, .. } => div()
                .flex()
                .flex_row()
                .items_start()
                .child(
                    div()
                        .id(ElementId::NamedInteger("toggle-task".into(), index as u64))
                        .w(px(22.))
                        .h(px(size * line_height))
                        .flex()
                        .items_center()
                        .child(checkbox(checked, 16., 11., 3., p.t300, 1.5, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_task(index, cx);
                        })),
                )
                .child(body(line_height))
                .into_any_element(),
            ProseBlock::Bullet(_) | ProseBlock::Ordered { .. } => {
                let (marker, x) = match &block {
                    ProseBlock::Ordered { number, .. } => (format!("{number}."), 0.),
                    _ => ("•".to_owned(), 6.),
                };
                div()
                    .relative()
                    .pl(px(22.))
                    .flex()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(x))
                            .text_style(TextStyle::new(size).line_height(line_height))
                            .text_color(p.t300)
                            .child(marker),
                    )
                    .child(body(line_height))
                    .into_any_element()
            }
            ProseBlock::Paragraph(_) => div().flex().child(body(line_height)).into_any_element(),
        }
    }

    fn text_element(
        &mut self,
        index: usize,
        rendered: Rendered,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let styled = StyledText::new(rendered.text)
            .with_highlights(rendered.highlights)
            .with_font_family_overrides(rendered.mono);
        if rendered.links.is_empty() {
            return styled.into_any_element();
        }
        let ranges = rendered.links.iter().map(|(r, _)| r.clone()).collect();
        let targets: Vec<LinkTarget> = rendered.links.into_iter().map(|(_, t)| t).collect();
        let (tapped, weak) = (self.link_tapped.clone(), cx.entity().downgrade());
        InteractiveText::new(
            ElementId::NamedInteger("prose-text".into(), index as u64),
            styled,
        )
        .on_click(ranges, move |link, window, cx| {
            tapped.set(true);
            let target = targets[link].clone();
            weak.update(cx, |this, cx| this.open_link(target, window, cx))
                .ok();
        })
        .into_any_element()
    }

    fn diagram_row(
        &mut self,
        block: &DiagramBlock,
        editable: bool,
        changed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let state = self.diagram(&block.source, cx);
        let first = block.lines.start;
        let content: AnyElement = match state {
            DiagramState::Drawing => div()
                .p(px(24.))
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child("Rendering diagram…")
                .into_any_element(),
            DiagramState::Drawn(image, width, height) => div()
                .w_full()
                .max_w(px(width as f32))
                .child(
                    img(image)
                        .w_full()
                        .aspect_ratio(width as f32 / height.max(1.) as f32),
                )
                .into_any_element(),
            DiagramState::Failed(message) => div()
                .w_full()
                .min_h(px(100.))
                .px(px(16.))
                .py(px(12.))
                .pr(px(if editable { 52. } else { 16. }))
                .rounded(px(4.))
                .bg(rgba(0xEF44441A))
                .text_style(TextStyle::new(13.).mono())
                .text_color(rgb(0xDC2626))
                .child(format!("Mermaid Error: {message}"))
                .into_any_element(),
        };
        let mut bar: Hsla = rgb(CHANGED_BAR).into();
        bar.a = 0.5;
        div()
            .flex_none()
            .relative()
            .w_full()
            .min_h(px(100.))
            .flex()
            .items_center()
            .when(changed, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-3.))
                        .top(px(7.))
                        .bottom(px(7.))
                        .w(px(3.))
                        .bg(bar),
                )
            })
            .child(content)
            .when(editable, |d| {
                d.child(div().absolute().top_0().right(px(-4.)).child(tool_button(
                    ElementId::NamedInteger("edit-diagram".into(), first as u64),
                    "pencil",
                    16.,
                    cx,
                    cx.listener(move |this, _, window, cx| this.begin_edit(first, window, cx)),
                )))
            })
            .into_any_element()
    }
}

/// `CheckboxMark`: the primary fill and tick when on, an outline when off.
fn checkbox(
    on: bool,
    side: f32,
    tick: f32,
    radius: f32,
    off: Hsla,
    stroke: f32,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .size(px(side))
        .flex_none()
        .rounded(px(radius))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.bg(p.primary).border_1().border_color(p.primary))
        .when(!on, |d| d.border(px(stroke)).border_color(off))
        .when(on, |d| d.child(icon("check", tick, p.primary_foreground)))
}

impl Render for ProseFileScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let search = icon_button(
            "find-in-file",
            "search",
            cx,
            cx.listener(|this, _, window, cx| this.toggle_find(window, cx)),
        );
        let bar = file_nav_bar(
            &self.panels,
            &self.location.path,
            Some(search.into_any_element()),
            cx,
        );
        let (phase, line_height, editable, text, changed_lines, truncated) = {
            let document = self.document.read(cx);
            (
                document.phase.clone(),
                document.line_height,
                document.is_editable(),
                document.text(),
                document.changed_lines(),
                document
                    .state
                    .as_ref()
                    .filter(|s| s.truncated)
                    .map(|s| s.size),
            )
        };
        let body = match phase {
            Phase::Loading => editor_status("Loading file…", false, cx).into_any_element(),
            Phase::Failed(message) => editor_status(message, false, cx).into_any_element(),
            Phase::Ready => {
                let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
                let frontmatter = Frontmatter::parse(&lines);
                let start = frontmatter.body_start;
                let matches = if self.find.is_some() {
                    find_matches(&lines, start, &self.find_query)
                } else {
                    Vec::new()
                };
                let current = current_match(&matches, self.find_index);
                let find = self.find.clone().map(|input| {
                    let total: usize = matches.iter().map(|(_, c)| c).sum();
                    find_bar(&input, self.find_index, total, &self.find_query, cx)
                });
                let content: AnyElement = match self.source.clone() {
                    Some(view) => source_layout(view, cx),
                    None => {
                        if !self.revealed {
                            self.revealed = true;
                            if let Some(line) = self.location.line {
                                self.scroll_to_line(
                                    &lines,
                                    start,
                                    (line as usize).saturating_sub(1),
                                );
                            }
                        }
                        let shown = self.shown_lines(&lines, start);
                        let size = DEFAULT_FONT_SIZE;
                        let mut column = div()
                            .id("prose")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .px(px(16.))
                            .pt(px(24.))
                            .pb(px(60.))
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .pb(px(16.))
                                    .child(self.title_field(editable, window, cx))
                                    .child(div().pt(px(12.)).child(self.properties(
                                        &frontmatter.properties,
                                        editable,
                                        cx,
                                    ))),
                            );
                        for row in rows(&lines, start, &shown) {
                            column = column.child(match row {
                                Row::Line(index) => {
                                    let current =
                                        current.filter(|(l, _)| *l == index).map(|(_, i)| i);
                                    self.line(
                                        index,
                                        &lines[index],
                                        changed_lines.contains(&(index + 1)),
                                        current,
                                        size,
                                        line_height,
                                        editable,
                                        cx,
                                    )
                                }
                                Row::Diagram(block) => {
                                    let changed = block
                                        .lines
                                        .clone()
                                        .any(|l| changed_lines.contains(&(l + 1)));
                                    self.diagram_row(&block, editable, changed, cx)
                                }
                            });
                        }
                        column.into_any_element()
                    }
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(truncated, |c, size| {
                        c.child(super::large_file_notice(size, cx))
                    })
                    .children(find)
                    .child(content)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

/// The source layout: "Properties (Source)" with the button back, over the code editor.
fn source_layout(view: Entity<TextView>, cx: &mut Context<ProseFileScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let (scroll, focus) = {
        let view = view.read(cx);
        (view.scroll.clone(), view.focus_handle())
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(16.))
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .px(px(6.))
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .text_color(p.t300)
                        .child("Properties (Source)"),
                )
                .child(tool_button(
                    "switch-to-ui",
                    "layout-list",
                    16.,
                    cx,
                    cx.listener(|this, _, _, cx| this.show_source(false, cx)),
                )),
        )
        .child(
            div()
                .id("prose-source")
                .flex_1()
                .min_h_0()
                .track_focus(&focus)
                .track_scroll(&scroll)
                .overflow_scroll()
                .child(TextView::element(view)),
        )
        .into_any_element()
}

/// `.ffind` over the rendered body.
fn find_bar(
    input: &Entity<TextInput>,
    index: usize,
    total: usize,
    query: &str,
    cx: &mut Context<ProseFileScreen>,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let step =
        |id: &'static str, glyph: &'static str, delta: i64, cx: &mut Context<ProseFileScreen>| {
            div()
                .id(id)
                .w(px(40.))
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 16., p.t300))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if delta == 0 {
                        this.toggle_find(window, cx);
                    } else {
                        this.step(delta, cx);
                    }
                }))
        };
    div().px(px(12.)).py(px(8.)).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .pl(px(10.))
            .pr(px(4.))
            .py(px(2.))
            .rounded(px(8.))
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .shadow(crate::ui::elevation::floating_shadow(cx))
            .child(icon("search", 15., p.t300))
            .child(
                div()
                    .flex_1()
                    .h(px(40.))
                    .pl(px(6.))
                    .flex()
                    .items_center()
                    .text_style(TextStyle::new(15.))
                    .child(input.clone()),
            )
            .child(
                div()
                    .px(px(4.))
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(super::text_view::find_counter(index, total, query)),
            )
            .child(step("find-previous", "arrow-up", -1, cx))
            .child(step("find-next", "arrow-down", 1, cx))
            .child(step("find-close", "x", 0, cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_owned).collect()
    }

    #[test]
    fn diagrams_render_as_one_row_unless_shown() {
        let text = lines("---\na: 1\n---\nintro\n```mermaid\ngraph TD\n```\nend");
        let start = Frontmatter::parse(&text).body_start;
        assert_eq!(start, 3);
        let block = DiagramBlock {
            lines: 4..7,
            source: "graph TD".into(),
        };
        assert_eq!(
            rows(&text, start, &[]),
            vec![Row::Line(3), Row::Diagram(block), Row::Line(7)]
        );
        assert_eq!(
            rows(&text, start, &[5]),
            (3..8).map(Row::Line).collect::<Vec<_>>(),
            "an edited line shows its diagram's source"
        );
    }

    #[test]
    fn find_walks_the_rendered_matches() {
        let text = lines("# Note\nsee **note** and note\n- [ ] no match\n[x](https://note)");
        let matches = find_matches(&text, 0, "note");
        assert_eq!(
            matches,
            vec![(0, 1), (1, 2)],
            "link targets are not rendered"
        );
        assert_eq!(current_match(&matches, 0), Some((0, 0)));
        assert_eq!(current_match(&matches, 2), Some((1, 1)));
        assert_eq!(current_match(&matches, 3), Some((0, 0)), "wraps");
        assert_eq!(current_match(&[], 0), None);
    }

    #[test]
    fn lines_and_titles_map_to_the_file() {
        assert_eq!(line_chars("ab\nçd\n", 1), 3..5);
        assert_eq!(line_chars("ab\nçd\n", 2), 6..6);
        assert_eq!(renamed("docs/Plan.md", "Roadmap"), "docs/Roadmap.md");
        assert_eq!(renamed("README", "Read me"), "Read me");
        assert_eq!(stem("notes/.hidden"), ".hidden");
    }

    #[test]
    fn overlapping_highlights_merge() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight(700.)),
            ..Default::default()
        };
        let ground = HighlightStyle {
            background_color: Some(gpui::red()),
            ..Default::default()
        };
        let runs = merged(vec![(0..4, bold), (2..6, ground)]);
        assert_eq!(
            runs.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
            vec![0..2, 2..4, 4..6]
        );
        assert_eq!(runs[1].1.font_weight, Some(FontWeight(700.)));
        assert_eq!(runs[1].1.background_color, Some(gpui::red()));
    }
}
