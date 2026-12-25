//! Markdown an agent wrote, at the conversation's reading size: paragraphs,
//! headings, lists, quotes, code blocks, tables, images, diagrams and rules
//! (desktop: components/markdown.tsx). Paths in code spans and links open once
//! the desktop confirms they exist; a reply's images and Mermaid blocks are
//! drawn by the screen that hosts the text (`ReplyHost`).
use super::artifact::Kind;
use super::colors::{alpha, ConversationColors};
use super::find::{self, FindHighlight};
use crate::services::conversation::links::{
    looks_like_file_path, web_address, LinkDestination, PathTarget,
};
use crate::theme::{TextStyle, TextStyled, ThemeExt, MONO_FAMILY};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontStyle, FontWeight,
    HighlightStyle, Hsla, SharedString, StrikethroughStyle, StyledText, Window,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

/// A text with its inline styles, as byte ranges of `text`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<(Range<usize>, Span)>,
    /// What the text links, by range.
    pub links: Vec<InlineLink>,
    /// Images, each on a line of its own at its place in the text.
    pub images: Vec<InlineImage>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub strike: bool,
}

/// A link of a text: a Markdown link, or a code span that reads as an address or a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineLink {
    pub range: Range<usize>,
    pub destination: LinkDestination,
    /// Written as a code span.
    pub code: bool,
}

/// `![alt](source)`, at byte `at` of its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineImage {
    pub at: usize,
    pub alt: String,
    pub source: String,
}

impl Inline {
    /// The text and its images in reading order: text pieces as byte ranges,
    /// images that follow one another with only space between them together.
    pub fn pieces(&self) -> Vec<Piece<'_>> {
        let mut pieces = Vec::new();
        let mut start = 0;
        for image in &self.images {
            if image.at > start && !self.text[start..image.at].trim().is_empty() {
                pieces.push(Piece::Text(start..image.at));
            }
            match pieces.last_mut() {
                Some(Piece::Images(run)) => run.push(image),
                _ => pieces.push(Piece::Images(vec![image])),
            }
            start = start.max(image.at);
        }
        if start < self.text.len() && !self.text[start..].trim().is_empty() {
            pieces.push(Piece::Text(start..self.text.len()));
        }
        pieces
    }
}

pub enum Piece<'a> {
    Text(Range<usize>),
    /// One image, or several in a row.
    Images(Vec<&'a InlineImage>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Quote(Vec<Block>),
    Code {
        language: Option<String>,
        text: String,
    },
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Parses `markdown` into blocks.
pub fn parse(markdown: &str) -> Vec<Block> {
    parse_with_artifacts(markdown).0
}

/// The second vector follows code blocks in reading order (including nested blocks).
pub fn parse_with_artifacts(markdown: &str) -> (Vec<Block>, Vec<Option<Kind>>) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut builder = Builder {
        frames: vec![Frame::Root(Vec::new())],
        ..Builder::default()
    };
    let mut artifacts = Vec::new();
    let mut content_end = 0;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match &event {
            Event::Start(Tag::CodeBlock(_)) => content_end = range.start,
            Event::Text(_) if builder.code.is_some() => content_end = range.end,
            Event::End(TagEnd::CodeBlock) => {
                // CommonMark also emits End at EOF or when a containing quote/list
                // ends. Only a real closing fence extends past the final code text.
                let kind = builder.code.as_ref().and_then(|(language, code)| {
                    if code.trim().is_empty() || content_end >= range.end {
                        return None;
                    }
                    Kind::language(language.as_deref()?)
                });
                artifacts.push(kind);
            }
            _ => {}
        }
        builder.event(event);
    }
    (builder.finish(), artifacts)
}

/// What is being built: the blocks of the document or of an open container.
enum Frame {
    Root(Vec<Block>),
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Item {
        checked: Option<bool>,
        blocks: Vec<Block>,
    },
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
        row: Vec<Inline>,
        in_head: bool,
    },
}

#[derive(Default)]
struct Builder {
    frames: Vec<Frame>,
    /// The text being collected (a paragraph, heading, cell or tight list item).
    inline: Option<Inline>,
    heading: Option<u8>,
    code: Option<(Option<String>, String)>,
    style: Span,
    link: Option<String>,
    link_start: usize,
    /// The alt text of the image being read, and its source.
    image: Option<(String, String)>,
}

impl Builder {
    /// The blocks of the innermost container that holds blocks (the root is always there).
    fn blocks(&mut self) -> &mut Vec<Block> {
        let at = self
            .frames
            .iter()
            .rposition(|f| matches!(f, Frame::Root(_) | Frame::Quote(_) | Frame::Item { .. }))
            .expect("the root frame holds blocks");
        match &mut self.frames[at] {
            Frame::Root(blocks) | Frame::Quote(blocks) | Frame::Item { blocks, .. } => blocks,
            Frame::List { .. } | Frame::Table { .. } => {
                unreachable!("found a frame that holds blocks")
            }
        }
    }

    fn push_text(&mut self, text: &str, span: Span) {
        if let Some((alt, _)) = &mut self.image {
            alt.push_str(text);
            return;
        }
        let inline = self.inline.get_or_insert_with(Inline::default);
        let start = inline.text.len();
        inline.text.push_str(text);
        if span != Span::default() {
            inline.spans.push((start..inline.text.len(), span));
        }
    }

    /// A code span: an address reads as a link wherever it is written; a path once it is known to exist.
    fn push_code(&mut self, text: &str) {
        let span = Span {
            code: true,
            ..self.style
        };
        let inside_link = self.link.is_some();
        self.push_text(text, span);
        if inside_link || self.image.is_some() {
            return;
        }
        let destination = if let Some(url) = web_address(text) {
            LinkDestination::Web(url)
        } else if looks_like_file_path(text) {
            LinkDestination::Path(text.trim().to_owned())
        } else {
            return;
        };
        let inline = self.inline.as_mut().expect("the code span was pushed");
        let end = inline.text.len();
        inline.links.push(InlineLink {
            range: end - text.len()..end,
            destination,
            code: true,
        });
    }

    /// Ends the open text as a paragraph, unless a heading or cell owns it.
    fn flush_paragraph(&mut self) {
        if let Some(inline) = self.inline.take() {
            if !inline.text.trim().is_empty() || !inline.images.is_empty() {
                self.blocks().push(Block::Paragraph(inline));
            }
        }
    }

    fn event(&mut self, event: Event) {
        if let Some((_, code)) = &mut self.code {
            match event {
                Event::Text(text) => code.push_str(&text),
                Event::End(TagEnd::CodeBlock) => {
                    let (language, code) = self.code.take().unwrap_or_default();
                    let text = code.strip_suffix('\n').unwrap_or(&code).to_owned();
                    self.blocks().push(Block::Code { language, text });
                }
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.push_text(&text, self.style),
            Event::Code(text) => self.push_code(&text),
            Event::SoftBreak => self.push_text(" ", self.style),
            Event::HardBreak => self.push_text("\n", self.style),
            Event::Rule => {
                self.flush_paragraph();
                self.blocks().push(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item { checked: slot, .. }) = self.frames.last_mut() {
                    *slot = Some(checked);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => self.push_text(&html, self.style),
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.flush_paragraph(),
            Tag::Heading { level, .. } => {
                self.flush_paragraph();
                self.heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
            }
            Tag::BlockQuote(_) => {
                self.flush_paragraph();
                self.frames.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush_paragraph();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(str::to_owned)
                        .filter(|l| !l.is_empty()),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((language, String::new()));
            }
            Tag::List(start) => {
                self.flush_paragraph();
                self.frames.push(Frame::List {
                    ordered: start.is_some(),
                    start: start.unwrap_or(1),
                    items: Vec::new(),
                });
            }
            Tag::Item => {
                self.flush_paragraph();
                self.frames.push(Frame::Item {
                    checked: None,
                    blocks: Vec::new(),
                });
            }
            Tag::Table(alignments) => {
                self.flush_paragraph();
                self.frames.push(Frame::Table {
                    alignments,
                    header: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                    in_head: false,
                });
            }
            Tag::TableHead => {
                if let Some(Frame::Table { in_head, .. }) = self.frames.last_mut() {
                    *in_head = true;
                }
            }
            Tag::TableRow | Tag::TableCell => self.inline = None,
            Tag::Emphasis => self.style.emphasis = true,
            Tag::Strong => self.style.strong = true,
            Tag::Strikethrough => self.style.strike = true,
            Tag::Link { dest_url, .. } => {
                self.link = Some(dest_url.to_string());
                self.link_start = self.inline.as_ref().map_or(0, |i| i.text.len());
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((String::new(), dest_url.to_string()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_paragraph(),
            TagEnd::Heading(_) => {
                let inline = self.inline.take().unwrap_or_default();
                let level = self.heading.take().unwrap_or(1);
                self.blocks().push(Block::Heading(level, inline));
            }
            TagEnd::BlockQuote(_) => {
                self.flush_paragraph();
                if let Some(Frame::Quote(blocks)) = self.frames.pop() {
                    self.blocks().push(Block::Quote(blocks));
                }
            }
            TagEnd::List(_) => {
                if let Some(Frame::List {
                    ordered,
                    start,
                    items,
                }) = self.frames.pop()
                {
                    self.blocks().push(Block::List {
                        ordered,
                        start,
                        items,
                    });
                }
            }
            TagEnd::Item => {
                self.flush_paragraph();
                if let Some(Frame::Item { checked, blocks }) = self.frames.pop() {
                    if let Some(Frame::List { items, .. }) = self.frames.last_mut() {
                        items.push(ListItem { checked, blocks });
                    }
                }
            }
            TagEnd::TableCell => {
                let cell = self.inline.take().unwrap_or_default();
                if let Some(Frame::Table { row, .. }) = self.frames.last_mut() {
                    row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(Frame::Table {
                    header,
                    row,
                    in_head,
                    ..
                }) = self.frames.last_mut()
                {
                    *header = std::mem::take(row);
                    *in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(Frame::Table {
                    rows,
                    row,
                    in_head,
                    header,
                    ..
                }) = self.frames.last_mut()
                {
                    if *in_head {
                        *header = std::mem::take(row);
                    } else {
                        rows.push(std::mem::take(row));
                    }
                }
            }
            TagEnd::Table => {
                if let Some(Frame::Table {
                    alignments,
                    header,
                    rows,
                    ..
                }) = self.frames.pop()
                {
                    self.blocks().push(Block::Table {
                        alignments,
                        header,
                        rows,
                    });
                }
            }
            TagEnd::Emphasis => self.style.emphasis = false,
            TagEnd::Strong => self.style.strong = false,
            TagEnd::Strikethrough => self.style.strike = false,
            TagEnd::Link => {
                if let (Some(link), Some(inline)) = (self.link.take(), self.inline.as_mut()) {
                    let range = self.link_start..inline.text.len();
                    if !range.is_empty() {
                        // Code spans inside the link are the link's text.
                        inline
                            .links
                            .retain(|l| !(l.code && l.range.start >= range.start));
                        inline.links.push(InlineLink {
                            range,
                            destination: LinkDestination::of(&link),
                            code: false,
                        });
                    }
                }
            }
            TagEnd::Image => {
                if let Some((alt, source)) = self.image.take() {
                    let inline = self.inline.get_or_insert_with(Inline::default);
                    inline.images.push(InlineImage {
                        at: inline.text.len(),
                        alt,
                        source,
                    });
                }
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush_paragraph();
        if let Some((language, text)) = self.code.take() {
            // A code block still being written.
            self.blocks().push(Block::Code { language, text });
        }
        while self.frames.len() > 1 {
            self.flush_paragraph();
            match self.frames.pop() {
                Some(Frame::Item { checked, blocks }) => {
                    if let Some(Frame::List { items, .. }) = self.frames.last_mut() {
                        items.push(ListItem { checked, blocks });
                    }
                }
                Some(Frame::List {
                    ordered,
                    start,
                    items,
                }) => self.blocks().push(Block::List {
                    ordered,
                    start,
                    items,
                }),
                Some(Frame::Quote(blocks)) => self.blocks().push(Block::Quote(blocks)),
                Some(Frame::Table {
                    alignments,
                    header,
                    rows,
                    ..
                }) => self.blocks().push(Block::Table {
                    alignments,
                    header,
                    rows,
                }),
                Some(Frame::Root(_)) | None => {}
            }
        }
        match self.frames.pop() {
            Some(Frame::Root(blocks)) => blocks,
            _ => Vec::new(),
        }
    }
}

/// How a Markdown text is set.
#[derive(Clone, Copy)]
pub struct MarkdownStyle {
    pub size: f32,
    pub color: Hsla,
    pub oblique: bool,
}

impl MarkdownStyle {
    pub fn new(size: f32, color: Hsla) -> Self {
        Self {
            size,
            color,
            oblique: false,
        }
    }
}

/// The screen a reply's text is shown on: it knows which paths exist and
/// opens them, and draws the reply's images and diagrams.
pub trait ReplyHost {
    /// What `text` opens, once the desktop confirmed it exists.
    fn path_target(&self, text: &str) -> Option<PathTarget>;
    fn open_path(&self, target: PathTarget, window: &mut Window, cx: &mut App);
    /// `![alt](source)`, or several in a row, on lines of their own.
    fn media(&self, id: &str, images: &[&InlineImage], cx: &App) -> AnyElement;
    /// A diagram (None for Mermaid) or an isolated static artifact.
    fn preview(
        &self,
        artifact: Option<Kind>,
        id: &str,
        source: &str,
        shows_source: bool,
        raw: AnyElement,
        cx: &App,
    ) -> AnyElement;
}

/// What a reply's text is shown with beyond its style.
#[derive(Clone, Default)]
pub struct Extras {
    pub host: Option<Rc<dyn ReplyHost>>,
    pub find: Option<FindHighlight>,
    /// The text is still being written: a code block it ends in is not whole yet.
    pub streaming: bool,
}

/// Renders `markdown`; `id` keeps its links' state apart from other messages'.
pub fn markdown(
    id: impl Into<SharedString>,
    markdown: &str,
    style: MarkdownStyle,
    cx: &App,
) -> AnyElement {
    rich_markdown(id, markdown, style, &Extras::default(), cx)
}

/// `markdown` with its paths, images, diagrams and find matches.
pub fn rich_markdown(
    id: impl Into<SharedString>,
    markdown: &str,
    style: MarkdownStyle,
    extras: &Extras,
    cx: &App,
) -> AnyElement {
    let id: SharedString = id.into();
    let (parsed, artifacts) = parse_with_artifacts(markdown);
    let unfinished_code = (extras.streaming && ends_in_open_fence(markdown))
        .then(|| code_block_count(&parsed).checked_sub(1))
        .flatten();
    let render = Render {
        extras,
        ordinal: Cell::new(0),
        code_index: Cell::new(0),
        unfinished_code,
        artifacts: &artifacts,
    };
    render.blocks(&id, &parsed, style, 12., cx)
}

/// The texts of a document in the order they render, as find counts its matches.
pub fn text_nodes(blocks: &[Block]) -> Vec<String> {
    fn inline(nodes: &mut Vec<String>, inline: &Inline) {
        for piece in inline.pieces() {
            if let Piece::Text(range) = piece {
                nodes.push(inline.text[range].to_owned());
            }
        }
    }
    fn walk(nodes: &mut Vec<String>, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(text) | Block::Heading(_, text) => inline(nodes, text),
                Block::List { items, .. } => items.iter().for_each(|i| walk(nodes, &i.blocks)),
                Block::Quote(inner) => walk(nodes, inner),
                Block::Code { text, .. } => nodes.push(text.clone()),
                Block::Table { header, rows, .. } => header
                    .iter()
                    .chain(rows.iter().flatten())
                    .for_each(|c| inline(nodes, c)),
                Block::Rule => {}
            }
        }
    }
    let mut nodes = Vec::new();
    walk(&mut nodes, blocks);
    nodes
}

/// Every code span and link destination that may name a path; code blocks are never probed.
pub fn path_candidates(blocks: &[Block]) -> Vec<String> {
    fn inline(found: &mut Vec<String>, inline: &Inline) {
        found.extend(inline.links.iter().filter_map(|l| match &l.destination {
            LinkDestination::Path(path) => Some(path.clone()),
            _ => None,
        }));
    }
    fn walk(found: &mut Vec<String>, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(text) | Block::Heading(_, text) => inline(found, text),
                Block::List { items, .. } => items.iter().for_each(|i| walk(found, &i.blocks)),
                Block::Quote(inner) => walk(found, inner),
                Block::Table { header, rows, .. } => header
                    .iter()
                    .chain(rows.iter().flatten())
                    .for_each(|c| inline(found, c)),
                Block::Code { .. } | Block::Rule => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&mut found, blocks);
    found
}

/// Every image source of a document, in reading order.
pub fn image_sources(blocks: &[Block]) -> Vec<String> {
    fn walk(found: &mut Vec<String>, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(text) | Block::Heading(_, text) => {
                    found.extend(text.images.iter().map(|i| i.source.clone()))
                }
                Block::List { items, .. } => items.iter().for_each(|i| walk(found, &i.blocks)),
                Block::Quote(inner) => walk(found, inner),
                Block::Table { header, rows, .. } => found.extend(
                    header
                        .iter()
                        .chain(rows.iter().flatten())
                        .flat_map(|c| c.images.iter().map(|i| i.source.clone())),
                ),
                Block::Code { .. } | Block::Rule => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&mut found, blocks);
    found
}

/// markdown.tsx: `language-mermaid`, whatever its case, as a whole word.
pub fn is_diagram(language: Option<&str>) -> bool {
    language.is_some_and(|l| {
        let lower = l.to_lowercase();
        lower.starts_with("mermaid")
            && !lower[7..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

fn code_block_count(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Code { .. } => 1,
            Block::List { items, .. } => items.iter().map(|i| code_block_count(&i.blocks)).sum(),
            Block::Quote(inner) => code_block_count(inner),
            _ => 0,
        })
        .sum()
}

/// Whether `source` stops inside a fenced code block (in a list or a quote too):
/// while a reply streams, its last block is not whole yet.
pub fn ends_in_open_fence(source: &str) -> bool {
    if !source.contains("```") && !source.contains("~~~") {
        return false;
    }
    let fence = |line: &str| -> Option<(char, usize, bool)> {
        let indented = line.trim_start_matches(' ');
        if line.len() - indented.len() >= 4 {
            return None;
        }
        let marker = indented.chars().next().filter(|c| *c == '`' || *c == '~')?;
        let length = indented.chars().take_while(|c| *c == marker).count();
        let info = indented[length..].trim();
        (length >= 3 && (marker == '~' || !info.contains('`'))).then_some((
            marker,
            length,
            info.is_empty(),
        ))
    };
    let mut open: Option<(char, usize)> = None;
    for line in source.split('\n') {
        let content = line.trim_start_matches([' ', '\t', '>']);
        match open {
            Some((marker, length)) => {
                if fence(content).is_some_and(|(m, l, bare)| m == marker && l >= length && bare) {
                    open = None;
                }
            }
            None => {
                let mut rest = content;
                // List markers before the fence.
                loop {
                    let trimmed = rest.trim_start_matches([' ', '\t', '>']);
                    let after = trimmed
                        .strip_prefix(['-', '*', '+'])
                        .or_else(|| {
                            let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                            (1..=9)
                                .contains(&digits)
                                .then(|| trimmed[digits..].strip_prefix(['.', ')']))
                                .flatten()
                        })
                        .filter(|a| a.starts_with([' ', '\t']));
                    match after {
                        Some(after) => rest = after,
                        None => {
                            rest = trimmed;
                            break;
                        }
                    }
                }
                open = fence(rest).map(|(m, l, _)| (m, l));
            }
        }
    }
    open.is_some()
}

/// One rendering's running counts: find matches and code blocks seen so far.
struct Render<'a> {
    extras: &'a Extras,
    ordinal: Cell<usize>,
    code_index: Cell<usize>,
    unfinished_code: Option<usize>,
    artifacts: &'a [Option<Kind>],
}

impl Render<'_> {
    fn blocks(
        &self,
        id: &str,
        blocks: &[Block],
        style: MarkdownStyle,
        spacing: f32,
        cx: &App,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(spacing))
            .w_full()
            .min_w_0()
            .children(
                blocks
                    .iter()
                    .enumerate()
                    .map(|(n, block)| self.block(&format!("{id}.{n}"), block, style, cx)),
            )
            .into_any_element()
    }

    fn block(&self, id: &str, block: &Block, style: MarkdownStyle, cx: &App) -> AnyElement {
        let p = cx.palette();
        match block {
            Block::Paragraph(inline) => {
                self.text(id, inline, style, style.size, 400., style.color, false, cx)
            }
            Block::Heading(level, inline) => {
                let size = [20., 18., 16., 16., 14., 14.][usize::from(*level).clamp(1, 6) - 1];
                let color = if *level >= 4 {
                    alpha(style.color, 0.8)
                } else {
                    style.color
                };
                div()
                    .pt(px(if *level <= 2 { 6. } else { 2. }))
                    .child(self.text(id, inline, style, size, 600., color, *level == 6, cx))
                    .into_any_element()
            }
            Block::List {
                ordered,
                start,
                items,
            } => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pl(px(4.))
                .children(items.iter().enumerate().map(|(n, item)| {
                    let marker = match item.checked {
                        Some(true) => "☑".to_owned(),
                        Some(false) => "☐".to_owned(),
                        None if *ordered => format!("{}.", start + n as u64),
                        None => "•".to_owned(),
                    };
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w(px(14.))
                                .flex()
                                .justify_end()
                                .text_style(TextStyle::new(style.size).line_height(1.625))
                                .text_color(style.color)
                                .child(marker),
                        )
                        .child(div().flex_1().min_w_0().child(self.blocks(
                            &format!("{id}.{n}"),
                            &item.blocks,
                            style,
                            4.,
                            cx,
                        )))
                }))
                .into_any_element(),
            Block::Quote(inner) => div()
                .pl(px(12.))
                .border_l_2()
                .border_color(alpha(p.t300, 0.4))
                .opacity(0.8)
                .child(self.blocks(
                    id,
                    inner,
                    MarkdownStyle {
                        oblique: true,
                        ..style
                    },
                    12.,
                    cx,
                ))
                .into_any_element(),
            Block::Code { language, text } => {
                let index = self.code_index.get();
                self.code_index.set(index + 1);
                let first = self.ordinal.get();
                let raw = self.code_text(id, text, style.color, cx);
                let shows_source = self.extras.find.as_ref().is_some_and(|find| {
                    find.active
                        .is_some_and(|active| (first..self.ordinal.get()).contains(&active))
                });
                let artifact = self.artifacts.get(index).copied().flatten();
                let mermaid =
                    is_diagram(language.as_deref()) && self.unfinished_code != Some(index);
                match &self.extras.host {
                    Some(host) if artifact.is_some() || mermaid => {
                        host.preview(artifact, id, text, shows_source, raw, cx)
                    }
                    _ => div()
                        .w_full()
                        .p(px(12.))
                        .rounded(px(6.))
                        .bg(p.muted)
                        .border_1()
                        .border_color(alpha(p.border, 0.5))
                        .child(raw)
                        .into_any_element(),
                }
            }
            Block::Table {
                alignments,
                header,
                rows,
            } => self.table(id, alignments, header, rows, style, cx),
            Block::Rule => div()
                .py(px(12.))
                .child(div().h(px(1.)).bg(p.muted))
                .into_any_element(),
        }
    }

    /// A code block's text in the monospaced face, its find matches tinted.
    fn code_text(&self, id: &str, text: &str, color: Hsla, cx: &App) -> AnyElement {
        let inline = Inline {
            text: text.to_owned(),
            ..Inline::default()
        };
        let highlights = self.find_highlights(&inline.text, cx);
        div()
            .w_full()
            .text_style(TextStyle::new(12.).mono().line_height(1.55))
            .text_color(color)
            .child(
                StyledText::new(inline.text)
                    .with_highlights(highlights)
                    .into_any_element(),
            )
            .id(SharedString::from(format!("code-{id}")))
            .into_any_element()
    }

    /// The find matches of one text node, counted in reading order.
    fn find_highlights(&self, text: &str, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(find) = &self.extras.find else {
            return Vec::new();
        };
        let primary = cx.palette().primary;
        find::ranges(&find.query, text)
            .into_iter()
            .map(|range| {
                let ordinal = self.ordinal.get();
                self.ordinal.set(ordinal + 1);
                let active = find.active == Some(ordinal);
                (
                    range,
                    HighlightStyle {
                        background_color: Some(alpha(primary, if active { 0.5 } else { 0.25 })),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    /// A text of the document; its images stand on lines of their own.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        id: &str,
        inline: &Inline,
        style: MarkdownStyle,
        size: f32,
        weight: f32,
        color: Hsla,
        uppercase: bool,
        cx: &App,
    ) -> AnyElement {
        let pieces = inline.pieces();
        if inline.images.is_empty() {
            return self.words(id, inline, style, size, weight, color, uppercase, cx);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .children(pieces.into_iter().enumerate().map(|(n, piece)| {
                match piece {
                    Piece::Text(range) => self.words(
                        &format!("{id}.{n}"),
                        &inline.slice(range),
                        style,
                        size,
                        weight,
                        color,
                        uppercase,
                        cx,
                    ),
                    Piece::Images(images) => match &self.extras.host {
                        Some(host) => host.media(&format!("{id}.{n}"), &images, cx),
                        None => div()
                            .text_style(TextStyle::new(size))
                            .text_color(alpha(color, 0.8))
                            .children(images.iter().map(|image| div().child(image.alt.clone())))
                            .into_any_element(),
                    },
                }
            }))
            .into_any_element()
    }

    /// One run of words at `size` and `weight`: bold, slanted, struck, code,
    /// links and find matches as runs.
    #[allow(clippy::too_many_arguments)]
    fn words(
        &self,
        id: &str,
        inline: &Inline,
        style: MarkdownStyle,
        size: f32,
        weight: f32,
        color: Hsla,
        uppercase: bool,
        cx: &App,
    ) -> AnyElement {
        let colors = ConversationColors::of(cx);
        let muted = cx.palette().muted;
        let host = self.extras.host.clone();
        let mut layers: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        for (range, span) in &inline.spans {
            layers.push((
                range.clone(),
                HighlightStyle {
                    color: span.emphasis.then(|| alpha(color, 0.8)),
                    font_weight: span.strong.then(|| FontWeight(weight.max(600.))),
                    font_style: span.emphasis.then_some(FontStyle::Oblique),
                    background_color: span.code.then_some(muted),
                    strikethrough: span.strike.then(|| StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(color),
                    }),
                    ..Default::default()
                },
            ));
        }
        // What a tap opens, by range: an address, or a path the desktop confirmed.
        let mut opens: Vec<(Range<usize>, Opens)> = Vec::new();
        for link in &inline.links {
            let (tint, open) = match &link.destination {
                LinkDestination::Web(url) => (
                    if link.code {
                        colors.text_link
                    } else {
                        colors.blue600
                    },
                    Some(Opens::Web(url.clone())),
                ),
                LinkDestination::Anchor => (colors.blue600, None),
                LinkDestination::Path(path) => {
                    match host.as_ref().and_then(|h| h.path_target(path)) {
                        Some(target) => (colors.text_link, Some(Opens::Path(target))),
                        None => continue,
                    }
                }
            };
            layers.push((
                link.range.clone(),
                HighlightStyle {
                    color: Some(tint),
                    font_weight: (!link.code).then(|| FontWeight(weight.max(500.))),
                    ..Default::default()
                },
            ));
            if let Some(open) = open {
                opens.push((link.range.clone(), open));
            }
        }
        layers.extend(self.find_highlights(&inline.text, cx));
        let text = if uppercase {
            let upper = inline.text.to_uppercase();
            if upper.len() == inline.text.len() {
                upper
            } else {
                inline.text.clone()
            }
        } else {
            inline.text.clone()
        };
        let highlights = flatten(&layers, text.len());
        let mono: Vec<(Range<usize>, SharedString)> = inline
            .spans
            .iter()
            .filter(|(_, span)| span.code)
            .map(|(range, _)| (range.clone(), SharedString::from(MONO_FAMILY)))
            .collect();
        let styled = StyledText::new(text)
            .with_highlights(highlights)
            .with_font_family_overrides(mono);
        let body = if opens.is_empty() {
            styled.into_any_element()
        } else {
            let ranges: Vec<Range<usize>> = opens.iter().map(|(r, _)| r.clone()).collect();
            tappable_text(
                ElementId::Name(format!("md-{id}").into()),
                styled,
                ranges,
                move |index, window, cx| match &opens[index].1 {
                    Opens::Web(url) => cx.open_url(url),
                    Opens::Path(target) => {
                        if let Some(host) = &host {
                            host.open_path(target.clone(), window, cx);
                        }
                    }
                },
            )
        };
        div()
            .w_full()
            .min_w_0()
            .text_style(TextStyle::new(size).weight(weight).line_height(1.625))
            .text_color(color)
            .when(style.oblique, |d| d.italic())
            .child(body)
            .into_any_element()
    }

    /// Columns share the width at hand; the header in small muted caps.
    fn table(
        &self,
        id: &str,
        alignments: &[Alignment],
        header: &[Inline],
        rows: &[Vec<Inline>],
        style: MarkdownStyle,
        cx: &App,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let cell = |n: usize,
                    cell: &Inline,
                    size: f32,
                    weight: f32,
                    color: Hsla,
                    at: &str,
                    upper: bool| {
            let alignment = alignments.get(n).copied().unwrap_or(Alignment::None);
            let inner = self.text(
                &format!("{id}.{at}.{n}"),
                cell,
                style,
                size,
                weight,
                color,
                upper,
                cx,
            );
            div()
                .flex_1()
                .min_w_0()
                .px(px(8.))
                .py(px(6.))
                .flex()
                .when(alignment == Alignment::Center, |d| d.justify_center())
                .when(alignment == Alignment::Right, |d| d.justify_end())
                .child(inner)
        };
        let header_row = div()
            .flex()
            .flex_row()
            .border_b_1()
            .border_color(p.border)
            .children(
                header
                    .iter()
                    .enumerate()
                    .map(|(n, c)| cell(n, c, 12., 600., p.t300, "h", true)),
            );
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(header_row)
            .children(rows.iter().enumerate().map(|(r, row)| {
                div()
                    .flex()
                    .flex_row()
                    .border_b_1()
                    .border_color(alpha(p.border, 0.6))
                    .children(
                        row.iter()
                            .enumerate()
                            .map(|(n, c)| cell(n, c, 14., 400., p.fg, &format!("r{r}"), false)),
                    )
            }))
            .into_any_element()
    }
}

/// What a tap on a range of a text opens.
enum Opens {
    Web(String),
    Path(PathTarget),
}

impl Inline {
    /// The part of the text in `range`, its styles and links clipped to it.
    pub fn slice(&self, range: Range<usize>) -> Inline {
        let clip = |r: &Range<usize>| {
            let start = r.start.max(range.start);
            let end = r.end.min(range.end);
            (start < end).then(|| start - range.start..end - range.start)
        };
        Inline {
            text: self.text[range.clone()].to_owned(),
            spans: self
                .spans
                .iter()
                .filter_map(|(r, span)| clip(r).map(|r| (r, *span)))
                .collect(),
            links: self
                .links
                .iter()
                .filter_map(|l| {
                    clip(&l.range).map(|r| InlineLink {
                        range: r,
                        destination: l.destination.clone(),
                        code: l.code,
                    })
                })
                .collect(),
            images: Vec::new(),
        }
    }
}

/// `text` whose `ranges` open something when tapped, by the range's index.
/// The text's own box takes the click and looks up the character under it, so
/// a tap whose press and release land in one frame counts (`InteractiveText`
/// arms its release listener only after the press is drawn and misses those).
/// A tap outside the ranges is left to what holds the text.
pub(super) fn tappable_text(
    id: ElementId,
    text: StyledText,
    ranges: Vec<Range<usize>>,
    on_tap: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let layout = text.layout().clone();
    div()
        .id(id)
        .child(text)
        .on_click(move |event, window, cx| {
            if matches!(event, ClickEvent::Keyboard(_)) {
                return;
            }
            let Ok(index) = layout.index_for_position(event.position()) else {
                return;
            };
            if let Some(n) = ranges.iter().position(|range| range.contains(&index)) {
                cx.stop_propagation();
                on_tap(n, window, cx);
            }
        })
        .into_any_element()
}

/// Layers of highlights as sorted, disjoint runs: where layers overlap, the
/// later layer's set fields win and the earlier's others stay.
pub(super) fn flatten(
    layers: &[(Range<usize>, HighlightStyle)],
    len: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = layers
        .iter()
        .flat_map(|(r, _)| [r.start.min(len), r.end.min(len)])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut runs = Vec::new();
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let mut style: Option<HighlightStyle> = None;
        for (range, layer) in layers {
            if range.start <= start && end <= range.end {
                style = Some(match style {
                    Some(current) => current.highlight(*layer),
                    None => *layer,
                });
            }
        }
        if let Some(style) = style {
            runs.push((start..end, style));
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_and_inline_styles_parse() {
        let blocks = parse("# Title\n\nSome **bold** and `code` and [a link](https://x.dev).\n\n- one\n- [x] two\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n| A | B |\n|---|--:|\n| 1 | 2 |\n\n---\n");
        assert_eq!(blocks.len(), 7, "{blocks:#?}");
        let Block::Heading(1, title) = &blocks[0] else {
            panic!()
        };
        assert_eq!(title.text, "Title");
        let Block::Paragraph(paragraph) = &blocks[1] else {
            panic!()
        };
        assert_eq!(paragraph.text, "Some bold and code and a link.");
        assert!(paragraph
            .spans
            .iter()
            .any(|(r, s)| s.strong && &paragraph.text[r.clone()] == "bold"));
        assert!(paragraph
            .spans
            .iter()
            .any(|(r, s)| s.code && &paragraph.text[r.clone()] == "code"));
        assert_eq!(
            paragraph.links[0].destination,
            LinkDestination::Web("https://x.dev".into())
        );
        let Block::List {
            ordered: false,
            items,
            ..
        } = &blocks[2]
        else {
            panic!()
        };
        assert_eq!(items[1].checked, Some(true));
        assert!(matches!(&blocks[3], Block::Quote(inner) if inner.len() == 1));
        assert_eq!(
            blocks[4],
            Block::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into()
            }
        );
        let Block::Table {
            header,
            rows,
            alignments,
        } = &blocks[5]
        else {
            panic!()
        };
        assert_eq!((header.len(), rows.len()), (2, 1));
        assert_eq!(alignments[1], Alignment::Right);
        assert_eq!(blocks[6], Block::Rule);
    }

    #[test]
    fn an_unfinished_code_block_still_shows() {
        let blocks = parse("Look:\n\n```\nlet x");
        assert_eq!(
            blocks.last(),
            Some(&Block::Code {
                language: None,
                text: "let x".into()
            })
        );
        let blocks = parse("1. a\n   - b\n2. c");
        let Block::List {
            ordered: true,
            items,
            ..
        } = &blocks[0]
        else {
            panic!("{blocks:#?}")
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0].blocks[1], Block::List { .. }));
    }

    #[test]
    fn images_stand_apart_and_code_spans_and_links_may_name_paths() {
        let blocks = parse(
            "See `src/main.rs:12`, [the docs](docs/a%20b.md), [site](https://x.dev) and `chro-ai.com`.\n\n![shot](out/shot.png)\nCaption `useState`",
        );
        let Block::Paragraph(first) = &blocks[0] else {
            panic!("{blocks:#?}")
        };
        let destinations: Vec<&LinkDestination> =
            first.links.iter().map(|l| &l.destination).collect();
        assert_eq!(
            destinations,
            [
                &LinkDestination::Path("src/main.rs:12".into()),
                &LinkDestination::Path("docs/a b.md".into()),
                &LinkDestination::Web("https://x.dev".into()),
                &LinkDestination::Web("https://chro-ai.com".into()),
            ]
        );
        assert_eq!(path_candidates(&blocks), ["src/main.rs:12", "docs/a b.md"]);
        let Block::Paragraph(second) = &blocks[1] else {
            panic!("{blocks:#?}")
        };
        assert_eq!(
            second.images,
            [InlineImage {
                at: 0,
                alt: "shot".into(),
                source: "out/shot.png".into()
            }]
        );
        assert_eq!(image_sources(&blocks), ["out/shot.png"]);
        assert!(matches!(
            second.pieces()[..],
            [Piece::Images(_), Piece::Text(_)]
        ));
        assert_eq!(text_nodes(&blocks).len(), 2, "the image is no text node");
    }

    #[test]
    fn images_in_a_row_stay_together_and_text_parts_them() {
        let blocks = parse("![a](a.png) ![b](b.png)\n![c](c.mp4)\nthen\n![d](d.png)");
        let Block::Paragraph(text) = &blocks[0] else {
            panic!("{blocks:#?}")
        };
        let shape: Vec<Vec<&str>> = text
            .pieces()
            .iter()
            .map(|piece| match piece {
                Piece::Images(run) => run.iter().map(|i| i.source.as_str()).collect(),
                Piece::Text(range) => vec![text.text[range.clone()].trim()],
            })
            .collect();
        assert_eq!(
            shape,
            [vec!["a.png", "b.png", "c.mp4"], vec!["then"], vec!["d.png"]]
        );
    }

    #[test]
    fn artifacts_require_a_real_close_even_when_streaming_stops() {
        let source =
            "~~~HTML title\r\n<p>Hello</p>\r\n~~~\r\n\n> ```svg\n> <svg/>\n\n````svg\n<svg/>\n```";
        let (_, kinds) = parse_with_artifacts(source);
        assert_eq!(kinds, [Some(Kind::Html), None, None]);
        let (_, kinds) = parse_with_artifacts(&format!("{source}`"));
        assert_eq!(kinds, [Some(Kind::Html), None, Some(Kind::Svg)]);
    }

    #[test]
    fn artifact_markup_never_becomes_a_workspace_path_or_markdown_image() {
        let (blocks, kinds) = parse_with_artifacts(
            "- ```sVg\n  <svg><image href='file:///private/a'/></svg>\n  ```\n\n```htmlx\na\n```\n\n![cat](cat.png)",
        );
        assert_eq!(kinds, [Some(Kind::Svg), None]);
        assert_eq!(image_sources(&blocks), ["cat.png"]);
        assert!(path_candidates(&blocks).is_empty());
    }

    #[test]
    fn mermaid_blocks_are_diagrams_unless_still_being_written() {
        assert!(is_diagram(Some("mermaid")));
        assert!(is_diagram(Some("Mermaid")));
        assert!(!is_diagram(Some("mermaidjs")));
        assert!(!is_diagram(Some("rust")));
        assert!(!is_diagram(None));
        assert!(ends_in_open_fence("Look:\n\n```mermaid\ngraph TD"));
        assert!(ends_in_open_fence("- item\n  ```mermaid\n  graph TD"));
        assert!(!ends_in_open_fence("```mermaid\ngraph TD\n```\nDone."));
        assert!(!ends_in_open_fence("No code."));
        let blocks = parse("```mermaid\ngraph TD\n  A-->B\n```");
        assert_eq!(
            blocks[0],
            Block::Code {
                language: Some("mermaid".into()),
                text: "graph TD\n  A-->B".into()
            }
        );
    }

    #[test]
    fn overlapping_highlights_flatten_into_disjoint_runs() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight(600.)),
            ..Default::default()
        };
        let tint = HighlightStyle {
            background_color: Some(gpui::black()),
            ..Default::default()
        };
        let runs = flatten(&[(0..6, bold), (3..9, tint)], 10);
        let ranges: Vec<Range<usize>> = runs.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, [0..3, 3..6, 6..9]);
        assert_eq!(runs[1].1.font_weight, Some(FontWeight(600.)));
        assert_eq!(runs[1].1.background_color, Some(gpui::black()));
        assert_eq!(runs[2].1.font_weight, None);
    }
}
