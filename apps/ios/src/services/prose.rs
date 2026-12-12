//! Markdown as the prose layout renders and edits it (the mock's `proseLine`,
//! the desktop's live-preview decorations and frontmatter-editor.tsx). Every
//! line renders on its own until it is tapped, then edits as its Markdown
//! source.
use regex::Regex;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| regex(r"^(#{1,6})\s+(.*)$"));
static TASK: LazyLock<Regex> = LazyLock::new(|| regex(r"^- \[( |x|X)\] (.*)$"));
static BULLET: LazyLock<Regex> = LazyLock::new(|| regex(r"^[-*] (.*)$"));
static ORDERED: LazyLock<Regex> = LazyLock::new(|| regex(r"^(\d+)\. (.*)$"));

/// One Markdown line as it renders when it is not being edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProseBlock {
    Heading { level: usize, text: String },
    Task { checked: bool, text: String },
    Bullet(String),
    Ordered { number: u64, text: String },
    Paragraph(String),
}

impl ProseBlock {
    pub fn parse(line: &str) -> Self {
        if let Some(c) = HEADING.captures(line) {
            return Self::Heading {
                level: c[1].len(),
                text: c[2].to_owned(),
            };
        }
        if let Some(c) = TASK.captures(line) {
            return Self::Task {
                checked: &c[1] != " ",
                text: c[2].to_owned(),
            };
        }
        if let Some(c) = BULLET.captures(line) {
            return Self::Bullet(c[1].to_owned());
        }
        if let Some(c) = ORDERED.captures(line) {
            if let Ok(number) = c[1].parse() {
                return Self::Ordered {
                    number,
                    text: c[2].to_owned(),
                };
            }
        }
        Self::Paragraph(line.to_owned())
    }

    /// The text after the block's marker.
    pub fn text(&self) -> &str {
        match self {
            Self::Heading { text, .. }
            | Self::Task { text, .. }
            | Self::Bullet(text)
            | Self::Ordered { text, .. }
            | Self::Paragraph(text) => text,
        }
    }
}

static CODE: LazyLock<Regex> = LazyLock::new(|| regex(r"^`([^`]+)`"));
static BOLD: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*\*([^*]+)\*\*"));
static STRIKE: LazyLock<Regex> = LazyLock::new(|| regex(r"^~~([^~]+)~~"));
static HIGHLIGHT: LazyLock<Regex> = LazyLock::new(|| regex(r"^==([^=]+)=="));
static WIKILINK: LazyLock<Regex> = LazyLock::new(|| regex(r"^\[\[([^\]|]+)(?:\|([^\]]+))?\]\]"));
static LINK: LazyLock<Regex> = LazyLock::new(|| regex(r"^\[([^\]]+)\]\(([^)\s]+)\)"));
static URL: LazyLock<Regex> = LazyLock::new(|| regex(r"^https?://[^\s<>()]+"));
static ITALIC_STAR: LazyLock<Regex> = LazyLock::new(|| regex(r"^\*([^*_\s][^*_]*)\*"));
static ITALIC_UNDERSCORE: LazyLock<Regex> = LazyLock::new(|| regex(r"^_([^*_\s][^*_]*)_"));

/// The arrow after a bare URL.
pub const URL_ARROW: &str = " \u{2197}\u{FE0E}";

/// Inline Markdown of a rendered line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProseInline {
    Text(String),
    Code(String),
    Bold(String),
    Italic(String),
    Strike(String),
    Highlight(String),
    /// `[[target]]` or `[[target|label]]`; opens the resolved note.
    Wikilink {
        target: String,
        label: String,
    },
    /// `[label](url)`.
    Link {
        label: String,
        url: String,
    },
    /// A bare `http(s)://` URL.
    Url(String),
}

impl ProseInline {
    pub fn parse(text: &str) -> Vec<Self> {
        let mut spans = Vec::new();
        let mut plain = String::new();
        let mut rest = text;
        let flush = |plain: &mut String, spans: &mut Vec<Self>| {
            if !plain.is_empty() {
                spans.push(Self::Text(std::mem::take(plain)));
            }
        };
        while !rest.is_empty() {
            let one = |re: &Regex| re.captures(rest).map(|c| (c[0].len(), c[1].to_owned()));
            let (length, span) = if let Some((n, s)) = one(&CODE) {
                (n, Self::Code(s))
            } else if let Some((n, s)) = one(&BOLD) {
                (n, Self::Bold(s))
            } else if let Some((n, s)) = one(&STRIKE) {
                (n, Self::Strike(s))
            } else if let Some((n, s)) = one(&HIGHLIGHT) {
                (n, Self::Highlight(s))
            } else if let Some(c) = WIKILINK.captures(rest) {
                let target = c[1].to_owned();
                let label = c
                    .get(2)
                    .map_or_else(|| target.clone(), |l| l.as_str().into());
                (c[0].len(), Self::Wikilink { target, label })
            } else if let Some(c) = LINK.captures(rest) {
                let (label, url) = (c[1].to_owned(), c[2].to_owned());
                (c[0].len(), Self::Link { label, url })
            } else if let Some(m) = URL.find(rest) {
                (m.end(), Self::Url(m.as_str().to_owned()))
            } else if let Some((n, s)) = plain
                .chars()
                .last()
                .is_none_or(|c| !c.is_alphanumeric())
                .then(|| one(&ITALIC_STAR).or_else(|| one(&ITALIC_UNDERSCORE)))
                .flatten()
            {
                (n, Self::Italic(s))
            } else {
                let c = rest.chars().next().expect("not empty");
                plain.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            };
            flush(&mut plain, &mut spans);
            spans.push(span);
            rest = &rest[length..];
        }
        flush(&mut plain, &mut spans);
        spans
    }

    /// What the span shows.
    pub fn shown(&self) -> String {
        match self {
            Self::Text(s)
            | Self::Code(s)
            | Self::Bold(s)
            | Self::Italic(s)
            | Self::Strike(s)
            | Self::Highlight(s) => s.clone(),
            Self::Wikilink { label, .. } | Self::Link { label, .. } => label.clone(),
            Self::Url(url) => format!("{url}{URL_ARROW}"),
        }
    }
}

/// The rendered text of a line, the text find counts matches in.
pub fn rendered_text(line: &str) -> String {
    ProseInline::parse(ProseBlock::parse(line).text())
        .iter()
        .map(ProseInline::shown)
        .collect()
}

/// Case-insensitive occurrences of `query` in `text`, as byte ranges.
pub fn occurrences(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let (haystack, needle) = (text.to_lowercase(), query.to_lowercase());
    // Lowercasing can change lengths outside ASCII; such text is matched exactly.
    let (haystack, needle) = if haystack.len() == text.len() {
        (haystack, needle)
    } else {
        (text.to_owned(), query.to_owned())
    };
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = haystack[from..].find(&needle) {
        let start = from + at;
        found.push(start..start + needle.len());
        from = start + needle.len();
    }
    found
}

/// The lines and the focused line with its caret (characters) after an edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineEdit {
    pub lines: Vec<String>,
    pub line: usize,
    pub offset: usize,
}

static TASK_MARKER: LazyLock<Regex> = LazyLock::new(|| regex(r"^- \[( |x|X)\] "));
static BULLET_MARKER: LazyLock<Regex> = LazyLock::new(|| regex(r"^[-*] "));
static ORDERED_MARKER: LazyLock<Regex> = LazyLock::new(|| regex(r"^(\d+)\. "));
static TASK_BOX: LazyLock<Regex> = LazyLock::new(|| regex(r"^- \[( |x|X)\]"));

/// A list marker and the marker the next item starts with.
fn list_marker(line: &str) -> Option<(String, String)> {
    if let Some(m) = TASK_MARKER.find(line) {
        return Some((m.as_str().into(), "- [ ] ".into()));
    }
    if let Some(m) = BULLET_MARKER.find(line) {
        return Some((m.as_str().into(), m.as_str().into()));
    }
    let c = ORDERED_MARKER.captures(line)?;
    let number: u64 = c[1].parse().ok()?;
    Some((c[0].to_owned(), format!("{}. ", number + 1)))
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(b, _)| b)
}

/// Return: splits the line at the caret and continues a list or task marker
/// (a checked task continues unchecked, an ordered item counts up). Return
/// on an item with only its marker ends the list instead.
pub fn split_line(lines: &[String], line: usize, offset: usize) -> LineEdit {
    let mut updated = lines.to_vec();
    let Some(text) = lines.get(line) else {
        return LineEdit {
            lines: updated,
            line,
            offset,
        };
    };
    let marker = list_marker(text);
    if let Some((prefix, _)) = &marker {
        if text == prefix {
            updated[line] = String::new();
            return LineEdit {
                lines: updated,
                line,
                offset: 0,
            };
        }
    }
    let cut = byte_of(text, offset);
    let continuation = marker.map(|(_, next)| next).unwrap_or_default();
    updated[line] = text[..cut].to_owned();
    updated.insert(line + 1, format!("{continuation}{}", &text[cut..]));
    LineEdit {
        lines: updated,
        line: line + 1,
        offset: continuation.chars().count(),
    }
}

/// Backspace at the start of a line joins it onto the previous one.
pub fn join_line(lines: &[String], line: usize) -> LineEdit {
    let mut updated = lines.to_vec();
    if line == 0 || line >= lines.len() {
        return LineEdit {
            lines: updated,
            line,
            offset: 0,
        };
    }
    let previous = updated[line - 1].clone();
    let removed = updated.remove(line);
    updated[line - 1] = previous.clone() + &removed;
    LineEdit {
        lines: updated,
        line: line - 1,
        offset: previous.chars().count(),
    }
}

pub fn toggle_task(line: &str) -> String {
    match TASK_BOX.captures(line) {
        Some(c) => {
            let marker = if &c[1] == " " { "- [x]" } else { "- [ ]" };
            format!("{marker}{}", &line[c[0].len()..])
        }
        None => line.to_owned(),
    }
}

/// The diagrams of a Markdown file from line `start` on (mermaid-plugin.ts
/// `findMermaidBlocks`): fenced blocks whose info string is exactly
/// `mermaid`, by their fence lines. One without its closing fence is still
/// being written.
pub fn diagram_blocks(lines: &[String], start: usize) -> Vec<DiagramBlock> {
    struct Fence {
        marker: char,
        length: usize,
        info: String,
    }
    fn opening(line: &str) -> Option<Fence> {
        let indented = line.trim_start_matches(' ');
        if line.len() - indented.len() >= 4 {
            return None;
        }
        let marker = indented.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let rest = indented.trim_start_matches(marker);
        let length = indented.len() - rest.len();
        let info = rest.trim().to_owned();
        (length >= 3 && (marker == '~' || !info.contains('`'))).then_some(Fence {
            marker,
            length,
            info,
        })
    }
    fn closes(fence: &Fence, line: &str) -> bool {
        let indented = line.trim_start_matches(' ');
        if line.len() - indented.len() >= 4 {
            return false;
        }
        let rest = indented.trim_start_matches(fence.marker);
        indented.len() - rest.len() >= fence.length && rest.trim().is_empty()
    }
    let mut blocks = Vec::new();
    let mut open: Option<(Fence, usize)> = None;
    for (index, line) in lines.iter().enumerate().skip(start) {
        if !line.contains(['`', '~']) {
            continue;
        }
        match &open {
            Some((fence, first)) => {
                if closes(fence, line) {
                    let source = lines[first + 1..index].join("\n").trim().to_owned();
                    if fence.info.eq_ignore_ascii_case("mermaid") && !source.is_empty() {
                        blocks.push(DiagramBlock {
                            lines: *first..index + 1,
                            source,
                        });
                    }
                    open = None;
                }
            }
            None => open = opening(line).map(|fence| (fence, index)),
        }
    }
    blocks
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramBlock {
    /// The fence lines and those between them.
    pub lines: std::ops::Range<usize>,
    pub source: String,
}

/// A frontmatter property value as the property editor types it
/// (frontmatter.ts `getFrontmatterValueType`).
#[derive(Clone, Debug, PartialEq)]
pub enum FrontmatterValue {
    Text(String),
    Number(f64),
    Checkbox(bool),
    /// `YYYY-MM-DD`.
    Date(String),
    Tags(Vec<String>),
    /// A map or a list of maps shown but not edited: the source lines, dedented.
    Nested(String),
}

/// The editable type of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Text,
    Number,
    Checkbox,
    Date,
    Tags,
}

impl ValueKind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Text => "type",
            Self::Number => "hash",
            Self::Checkbox => "toggle-left",
            Self::Date => "calendar",
            Self::Tags => "list",
        }
    }
}

impl FrontmatterValue {
    pub fn kind(&self) -> ValueKind {
        match self {
            Self::Text(_) | Self::Nested(_) => ValueKind::Text,
            Self::Number(_) => ValueKind::Number,
            Self::Checkbox(_) => ValueKind::Checkbox,
            Self::Date(_) => ValueKind::Date,
            Self::Tags(_) => ValueKind::Tags,
        }
    }

    /// The value's display string (`Number` without a trailing `.0`).
    pub fn display(&self) -> String {
        match self {
            Self::Text(text) | Self::Date(text) | Self::Nested(text) => text.clone(),
            Self::Number(number) => format_number(*number),
            Self::Checkbox(on) => on.to_string(),
            Self::Tags(tags) => tags.join(", "),
        }
    }
}

fn format_number(number: f64) -> String {
    if number.round() == number && number.abs() < 1e15 {
        (number as i64).to_string()
    } else {
        number.to_string()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrontmatterProperty {
    pub key: String,
    pub value: FrontmatterValue,
    /// Tags written as `[a, b]` rather than a block list; kept when rewriting.
    pub flow_list: bool,
    /// The source lines and the value they held, so an untouched property
    /// rewrites byte for byte.
    source: Option<(Vec<String>, FrontmatterValue)>,
}

/// YAML frontmatter at the top of a note, parsed line by line for the flat
/// shapes the property editor handles.
#[derive(Clone, Debug, PartialEq)]
pub struct Frontmatter {
    pub properties: Vec<FrontmatterProperty>,
    /// Index of the first body line (after the closing `---`); 0 without a block.
    pub body_start: usize,
}

/// The index of the line closing the note's frontmatter block, where
/// `document::frontmatter::split` (the desktop's reader) finds one. Only lines up to a
/// possible closing fence are joined, so a long note costs no more than its
/// block.
fn block_close(lines: &[String]) -> Option<usize> {
    let fence = |line: &str| line.strip_suffix('\r').unwrap_or(line) == "---";
    if !fence(lines.first()?) {
        return None;
    }
    (1..lines.len())
        .filter(|&index| fence(&lines[index]))
        .find(|&close| {
            let mut block = lines[..=close].join("\n");
            if close + 1 < lines.len() {
                block.push('\n');
            }
            document::frontmatter::split(&block).is_some()
        })
}

static IS_DATE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\d{4}-\d{2}-\d{2}$"));
static IS_NUMBER: LazyLock<Regex> = LazyLock::new(|| regex(r"^-?\d+(\.\d+)?$"));

impl Frontmatter {
    pub fn parse(lines: &[String]) -> Self {
        let Some(close) = block_close(lines) else {
            return Self {
                properties: Vec::new(),
                body_start: 0,
            };
        };
        let mut properties = Vec::new();
        let mut index = 1;
        while index < close {
            let line = &lines[index];
            let Some(colon) = key_colon(line) else {
                index += 1;
                continue;
            };
            let key = line[..colon].trim().to_owned();
            let rest = line[colon + 1..].trim();
            let mut next = index + 1;
            while next < close && lines[next].starts_with([' ', '\t', '-']) {
                next += 1;
            }
            let children = &lines[index + 1..next];
            let (value, flow_list) = if rest.is_empty() && !children.is_empty() {
                let items: Vec<&str> = children.iter().map(|c| c.trim()).collect();
                if items
                    .iter()
                    .all(|i| i.starts_with("- ") && key_colon(&i[2..]).is_none())
                {
                    let tags = items.iter().map(|i| unquote(i[2..].trim())).collect();
                    (FrontmatterValue::Tags(tags), false)
                } else {
                    (FrontmatterValue::Nested(dedent(children)), true)
                }
            } else {
                (scalar(rest), true)
            };
            properties.push(FrontmatterProperty {
                key,
                source: Some((lines[index..next].to_vec(), value.clone())),
                value,
                flow_list,
            });
            index = next;
        }
        Self {
            properties,
            body_start: close + 1,
        }
    }

    /// The note with its frontmatter replaced by `properties` (no block when empty).
    pub fn write(properties: &[FrontmatterProperty], lines: &[String]) -> Vec<String> {
        let body = &lines[Self::parse(lines).body_start..];
        if properties.is_empty() {
            return body.to_vec();
        }
        let mut block = vec!["---".to_owned()];
        for property in properties {
            match &property.source {
                Some((source, value)) if *value == property.value => {
                    block.extend_from_slice(source)
                }
                _ => block.extend(serialize(property)),
            }
        }
        block.push("---".into());
        block.extend_from_slice(body);
        block
    }
}

fn serialize(property: &FrontmatterProperty) -> Vec<String> {
    let key = &property.key;
    match &property.value {
        FrontmatterValue::Text(text) => vec![format!("{key}: {}", quote_if_needed(text))],
        FrontmatterValue::Number(number) => vec![format!("{key}: {}", format_number(*number))],
        FrontmatterValue::Checkbox(on) => vec![format!("{key}: {on}")],
        FrontmatterValue::Date(date) => vec![format!("{key}: {date}")],
        FrontmatterValue::Tags(tags) if property.flow_list || tags.is_empty() => {
            let items: Vec<String> = tags.iter().map(|t| quote_if_needed(t)).collect();
            vec![format!("{key}: [{}]", items.join(", "))]
        }
        FrontmatterValue::Tags(tags) => std::iter::once(format!("{key}:"))
            .chain(tags.iter().map(|t| format!("  - {}", quote_if_needed(t))))
            .collect(),
        FrontmatterValue::Nested(raw) => std::iter::once(format!("{key}:"))
            .chain(raw.split('\n').map(|l| format!("  {l}")))
            .collect(),
    }
}

/// The `key:` colon of a mapping line (not one inside a value or a URL).
fn key_colon(line: &str) -> Option<usize> {
    let first = line.chars().next()?;
    if matches!(first, ' ' | '\t' | '-' | '#') {
        return None;
    }
    let colon = line.find(':')?;
    let after = &line[colon + 1..];
    (after.is_empty() || after.starts_with(' ')).then_some(colon)
}

fn scalar(raw: &str) -> FrontmatterValue {
    if raw == "true" || raw == "false" {
        return FrontmatterValue::Checkbox(raw == "true");
    }
    if raw.len() >= 2 && raw.starts_with('[') && raw.ends_with(']') {
        let tags = raw[1..raw.len() - 1]
            .split(',')
            .map(|t| unquote(t.trim()))
            .filter(|t| !t.is_empty())
            .collect();
        return FrontmatterValue::Tags(tags);
    }
    if IS_NUMBER.is_match(raw) {
        if let Ok(number) = raw.parse() {
            return FrontmatterValue::Number(number);
        }
    }
    if IS_DATE.is_match(raw) {
        return FrontmatterValue::Date(raw.to_owned());
    }
    FrontmatterValue::Text(unquote(raw))
}

fn unquote(text: &str) -> String {
    let quoted = text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')));
    if !quoted {
        return text.to_owned();
    }
    let inner = &text[1..text.len() - 1];
    if text.starts_with('"') {
        inner.replace("\\\"", "\"")
    } else {
        inner.replace("''", "'")
    }
}

fn quote_if_needed(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let first = text.chars().next().expect("not empty");
    let reserved = text.contains(": ")
        || text.starts_with(' ')
        || text.ends_with(' ')
        || text.contains(" #")
        || "[]{}&*!|>'\"%@`#,-?".contains(first)
        || ["null", "~", "yes", "no"].contains(&text.to_lowercase().as_str());
    if !reserved && scalar(text) == FrontmatterValue::Text(text.to_owned()) {
        return text.to_owned();
    }
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn dedent(lines: &[String]) -> String {
    let indent = lines
        .iter()
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| l.get(indent..).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_owned).collect()
    }

    #[test]
    fn lines_render_by_their_marker() {
        assert_eq!(
            ProseBlock::parse("## Plan"),
            ProseBlock::Heading {
                level: 2,
                text: "Plan".into()
            }
        );
        assert_eq!(
            ProseBlock::parse("- [x] done"),
            ProseBlock::Task {
                checked: true,
                text: "done".into()
            }
        );
        assert_eq!(
            ProseBlock::parse("* item"),
            ProseBlock::Bullet("item".into())
        );
        assert_eq!(
            ProseBlock::parse("12. twelfth"),
            ProseBlock::Ordered {
                number: 12,
                text: "twelfth".into()
            }
        );
        assert_eq!(
            ProseBlock::parse("#hashtag"),
            ProseBlock::Paragraph("#hashtag".into())
        );
        assert_eq!(
            ProseBlock::parse("####### seven"),
            ProseBlock::Paragraph("####### seven".into())
        );
    }

    #[test]
    fn inline_markdown_becomes_spans() {
        use ProseInline::*;
        assert_eq!(
            ProseInline::parse("Run `cargo test` **now**, *please* or ~~not~~ ==here=="),
            vec![
                Text("Run ".into()),
                Code("cargo test".into()),
                Text(" ".into()),
                Bold("now".into()),
                Text(", ".into()),
                Italic("please".into()),
                Text(" or ".into()),
                Strike("not".into()),
                Text(" ".into()),
                Highlight("here".into()),
            ]
        );
        assert_eq!(
            ProseInline::parse("See [[Note|the note]], [docs](https://a.b/c) and https://x.y/z."),
            vec![
                Text("See ".into()),
                Wikilink {
                    target: "Note".into(),
                    label: "the note".into()
                },
                Text(", ".into()),
                Link {
                    label: "docs".into(),
                    url: "https://a.b/c".into()
                },
                Text(" and ".into()),
                Url("https://x.y/z.".into()),
            ]
        );
        assert_eq!(
            ProseInline::parse("snake_case_name"),
            vec![Text("snake_case_name".into())],
            "no emphasis inside a word"
        );
        assert_eq!(
            rendered_text("- [ ] visit https://a.b"),
            format!("visit https://a.b{URL_ARROW}")
        );
    }

    #[test]
    fn find_counts_case_insensitive_occurrences() {
        assert_eq!(occurrences("Abc abc ABC", "abc").len(), 3);
        assert_eq!(occurrences("aaa", "aa"), vec![0..2]);
        assert!(occurrences("text", "").is_empty());
    }

    #[test]
    fn return_continues_lists_and_backspace_joins() {
        let text = lines("- [x] one\n2. two\nplain");
        let split = split_line(&text, 0, 9);
        assert_eq!(split.lines, lines("- [x] one\n- [ ] \n2. two\nplain"));
        assert_eq!((split.line, split.offset), (1, 6));
        let ordered = split_line(&text, 1, 6);
        assert_eq!(ordered.lines[2], "3. ");
        let ended = split_line(&lines("- "), 0, 2);
        assert_eq!(ended.lines, lines(""));
        assert_eq!((ended.line, ended.offset), (0, 0));
        let mid = split_line(&lines("héllo"), 0, 2);
        assert_eq!(mid.lines, lines("hé\nllo"));
        let joined = join_line(&text, 2);
        assert_eq!(joined.lines, lines("- [x] one\n2. twoplain"));
        assert_eq!((joined.line, joined.offset), (1, 6));
        assert_eq!(toggle_task("- [ ] a"), "- [x] a");
        assert_eq!(toggle_task("- [X] a"), "- [ ] a");
        assert_eq!(toggle_task("a"), "a");
    }

    #[test]
    fn mermaid_fences_are_diagrams() {
        let text =
            lines("# T\n```mermaid\ngraph TD\n  A-->B\n```\n```js\nx\n```\n~~~~mermaid\nopen");
        assert_eq!(
            diagram_blocks(&text, 0),
            vec![DiagramBlock {
                lines: 1..5,
                source: "graph TD\n  A-->B".into()
            }]
        );
        assert!(diagram_blocks(&text, 2).is_empty());
    }

    #[test]
    fn frontmatter_types_its_values() {
        let note = lines("---\ntitle: \"Plan: v2\"\ncount: 3\nratio: 0.5\ndone: true\ndue: 2026-12-05\ntags: [a, 'b c']\naliases:\n  - one\n  - two\nmeta:\n  owner: me\n---\n# Body");
        let fm = Frontmatter::parse(&note);
        assert_eq!(fm.body_start, 13);
        let values: Vec<_> = fm
            .properties
            .iter()
            .map(|p| (p.key.as_str(), p.value.clone()))
            .collect();
        assert_eq!(
            values,
            vec![
                ("title", FrontmatterValue::Text("Plan: v2".into())),
                ("count", FrontmatterValue::Number(3.)),
                ("ratio", FrontmatterValue::Number(0.5)),
                ("done", FrontmatterValue::Checkbox(true)),
                ("due", FrontmatterValue::Date("2026-12-05".into())),
                (
                    "tags",
                    FrontmatterValue::Tags(vec!["a".into(), "b c".into()])
                ),
                (
                    "aliases",
                    FrontmatterValue::Tags(vec!["one".into(), "two".into()])
                ),
                ("meta", FrontmatterValue::Nested("owner: me".into())),
            ]
        );
        assert_eq!(fm.properties[1].value.display(), "3");
        assert_eq!(Frontmatter::parse(&lines("# no block")).body_start, 0);
        assert_eq!(Frontmatter::parse(&lines("---\nopen")).body_start, 0);
    }

    /// What counts as a frontmatter block is the desktop's (`document::frontmatter::split`):
    /// `...` does not close one, and a block may end the note.
    #[test]
    fn the_frontmatter_block_is_the_desktops() {
        for text in [
            "---\ntitle: a\n---\nbody",
            "---\ntitle: a\n...\nbody",
            "---\ntitle: a\n---",
            "---\r\ntitle: a\r\n---\r\nbody",
            "--- \ntitle: a\n---\nbody",
            "# none",
        ] {
            let fm = Frontmatter::parse(&lines(text));
            assert_eq!(
                fm.body_start > 0,
                document::frontmatter::split(text).is_some(),
                "{text:?}"
            );
        }
        let ended = Frontmatter::parse(&lines("---\ntitle: a\n---"));
        assert_eq!(ended.body_start, 3);
        assert_eq!(ended.properties[0].key, "title");
    }

    #[test]
    fn writing_keeps_untouched_properties_byte_for_byte() {
        let note = lines("---\ntitle:   'Kept'\ndone: false\naliases:\n  - one\n---\nbody");
        let mut properties = Frontmatter::parse(&note).properties;
        assert_eq!(Frontmatter::write(&properties, &note), note);
        properties[1].value = FrontmatterValue::Checkbox(true);
        properties[2].value = FrontmatterValue::Tags(vec!["one".into(), "yes".into()]);
        assert_eq!(
            Frontmatter::write(&properties, &note),
            lines("---\ntitle:   'Kept'\ndone: true\naliases:\n  - one\n  - \"yes\"\n---\nbody")
        );
        assert_eq!(Frontmatter::write(&[], &note), lines("body"));
    }
}
