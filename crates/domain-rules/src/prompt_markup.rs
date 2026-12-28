//! The self-describing markup a composer puts around a prompt's text, and
//! its lossless parse.
//!
//! A sent prompt is `[<context> block][<skills_context> block][image lines]
//! text`. Clients show the typed parts (pills, cards, counts) and never the
//! transport; the server reads the same grammar. A context block may also
//! end the prompt after a blank line: the server puts a scheduled run's
//! instruction there when the prompt is a slash command, which only works as
//! the first thing in a prompt.

use serde::{Deserialize, Serialize};
use server_contract::util::escape_xml_attr;

/// CSS-pixel box of an annotated element, relative to the page viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationRect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationViewport {
    pub width: i64,
    pub height: i64,
}

/// One comment the user pinned on an element of a rendered page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAnnotation {
    /// CSS selector that resolves to the element within the page.
    pub selector: String,
    /// Short human label, e.g. `button "Start trial"`.
    pub element: String,
    /// Visible text of the element, trimmed, when it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub rect: AnnotationRect,
    pub comment: String,
}

/// Every comment made on one rendered document in a single annotation pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAnnotations {
    /// Path of the annotated document, as the editor names it.
    pub path: String,
    pub viewport: Option<AnnotationViewport>,
    pub notes: Vec<PageAnnotation>,
}

const ANNOTATIONS_DESCRIPTION: &str = "Comments the user pinned on elements of the rendered page. selector is a CSS selector within that document; rect is x,y,width,height in CSS pixels of the viewport.";

impl PageAnnotations {
    /// The numbered comments, one per line.
    pub fn tooltip_content(&self) -> String {
        self.notes
            .iter()
            .enumerate()
            .map(|(index, note)| format!("{}. {}", index + 1, note.comment))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Label shown on the composer pill for an annotation pass.
    pub fn display_content(&self) -> String {
        let count = self.notes.len();
        format!(
            "{} · {count} {}",
            basename(&self.path),
            if count == 1 { "note" } else { "notes" }
        )
    }

    /// The `<page_annotations>` entry of a context block.
    pub fn context_tag(&self) -> String {
        let viewport = self
            .viewport
            .map(|viewport| format!(" viewport=\"{}x{}\"", viewport.width, viewport.height))
            .unwrap_or_default();
        let mut lines = vec![
            format!(
                "<page_annotations path=\"{}\"{viewport}>",
                escape_xml_attr(&self.path)
            ),
            ANNOTATIONS_DESCRIPTION.to_string(),
        ];
        for (index, note) in self.notes.iter().enumerate() {
            let AnnotationRect {
                x,
                y,
                width,
                height,
            } = note.rect;
            lines.push(format!(
                "<annotation n=\"{}\" selector=\"{}\" rect=\"{x},{y},{width},{height}\">",
                index + 1,
                escape_xml_attr(&note.selector)
            ));
            lines.push(format!(
                "<element>{}</element>",
                escape_xml_attr(&note.element)
            ));
            if let Some(text) = &note.text {
                lines.push(format!("<text>{}</text>", escape_xml_attr(text)));
            }
            lines.push(format!(
                "<comment>{}</comment>",
                escape_xml_attr(&note.comment)
            ));
            lines.push("</annotation>".to_string());
        }
        lines.push("</page_annotations>".to_string());
        lines.join("\n")
    }
}

/// A `<file>` or `<directory>` entry of a context block.
pub fn file_tag(path: &str, is_file: bool, branch: Option<&str>) -> String {
    format!(
        "<{} path=\"{}\"{} />",
        if is_file { "file" } else { "directory" },
        escape_xml_attr(path),
        branch_attribute(branch)
    )
}

/// A `<past_session>` entry of a context block. The referenced session's
/// digest is injected at execution time; the note says where the rest is.
pub fn session_tag(task_id: &str, branch: Option<&str>) -> String {
    format!(
        "<past_session task_id=\"{}\"{}>\nReferenced session. A summary is injected at execution time; run `chro session read {task_id} --format markdown` for the full transcript.\n</past_session>",
        escape_xml_attr(task_id),
        branch_attribute(branch)
    )
}

/// A `<skill>` entry of a skills block.
pub fn skill_tag(id: &str, name: &str) -> String {
    format!(
        "<skill id=\"{}\" name=\"{}\" />",
        escape_xml_attr(id),
        escape_xml_attr(name)
    )
}

fn branch_attribute(branch: Option<&str>) -> String {
    branch
        .filter(|branch| !branch.is_empty())
        .map(|branch| format!(" branch=\"{}\"", escape_xml_attr(branch)))
        .unwrap_or_default()
}

/// A prompt as sent: the context block, the skills block, one image line
/// per image (`(name, path)`, unescaped), then the trimmed text, joined by
/// newlines.
pub fn compose_prompt(
    context_tags: &[String],
    skill_tags: &[String],
    images: &[(&str, &str)],
    text: &str,
) -> String {
    let context = (!context_tags.is_empty())
        .then(|| format!("<context>\n{}\n</context>", context_tags.join("\n")));
    let skills = (!skill_tags.is_empty()).then(|| {
        format!(
            "<skills_context>\n{}\n</skills_context>",
            skill_tags.join("\n")
        )
    });
    let images = server_contract::image_lines(images.iter().copied());
    let text = text.trim();
    [
        context,
        skills,
        images,
        (!text.is_empty()).then(|| text.to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

/// The last non-empty segment of a `/`-separated path.
pub fn basename(path: &str) -> &str {
    path.rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
}

/// One entry of a context block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextEntry {
    File {
        path: String,
        /// `false` for a `<directory>` entry.
        is_file: bool,
        branch: Option<String>,
    },
    Session {
        task_id: String,
        branch: Option<String>,
    },
    Annotations(PageAnnotations),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillEntry {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageEntry {
    pub name: String,
    pub path: String,
}

/// A prompt split into what travels with it and the text the person wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUserContent {
    pub context_entries: Vec<ContextEntry>,
    pub skill_entries: Vec<SkillEntry>,
    pub image_entries: Vec<ImageEntry>,
    pub text: String,
}

/// The inverse of [`escape_xml_attr`].
pub fn unescape_xml_attr(value: &str) -> String {
    value
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let start = tag.find(&marker)? + marker.len();
    let end = tag[start..].find('"')? + start;
    Some(unescape_xml_attr(&tag[start..end]))
}

fn tag_occurrences<'a>(inner: &'a str, prefix: &str, suffix: &str) -> Vec<(usize, &'a str)> {
    let mut occurrences = Vec::new();
    let mut cursor = 0;
    while let Some(relative_start) = inner[cursor..].find(prefix) {
        let start = cursor + relative_start;
        let Some(relative_end) = inner[start..].find(suffix) else {
            break;
        };
        let end = start + relative_end + suffix.len();
        occurrences.push((start, &inner[start..end]));
        cursor = end;
    }
    occurrences
}

fn element_text(body: &str, name: &str) -> Option<String> {
    let start = body.find(&format!("<{name}>"))? + name.len() + 2;
    let end = body[start..].find(&format!("</{name}>"))? + start;
    Some(unescape_xml_attr(&body[start..end]))
}

fn parse_annotation_note(tag: &str) -> Option<PageAnnotation> {
    let (opening, body) = tag.split_once('>')?;
    let rect = attribute(opening, "rect")?
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<i64>, _>>()
        .ok()?;
    let &[x, y, width, height] = rect.as_slice() else {
        return None;
    };
    Some(PageAnnotation {
        selector: attribute(opening, "selector")?,
        element: element_text(body, "element").unwrap_or_default(),
        text: element_text(body, "text"),
        rect: AnnotationRect {
            x,
            y,
            width,
            height,
        },
        comment: element_text(body, "comment")?,
    })
}

fn parse_page_annotations(tag: &str) -> Option<PageAnnotations> {
    let (opening, body) = tag.split_once('>')?;
    let viewport = attribute(opening, "viewport").and_then(|viewport| {
        let (width, height) = viewport.split_once('x')?;
        Some(AnnotationViewport {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
        })
    });
    Some(PageAnnotations {
        path: attribute(opening, "path")?,
        viewport,
        notes: tag_occurrences(body, "<annotation ", "</annotation>")
            .into_iter()
            .filter_map(|(_, tag)| parse_annotation_note(tag))
            .collect(),
    })
}

fn branch(tag: &str) -> Option<String> {
    attribute(tag, "branch").filter(|value| !value.is_empty())
}

fn parse_context_entries(inner: &str) -> Vec<ContextEntry> {
    let mut indexed = Vec::new();
    for (kind, is_file) in [("<file ", true), ("<directory ", false)] {
        for (index, tag) in tag_occurrences(inner, kind, "/>") {
            if let Some(path) = attribute(tag, "path") {
                indexed.push((
                    index,
                    ContextEntry::File {
                        path,
                        is_file,
                        branch: branch(tag),
                    },
                ));
            }
        }
    }
    for (index, tag) in tag_occurrences(inner, "<past_session ", "</past_session>") {
        let opening = tag
            .split_once('>')
            .map(|(opening, _)| opening)
            .unwrap_or(tag);
        if let Some(task_id) = attribute(opening, "task_id") {
            indexed.push((
                index,
                ContextEntry::Session {
                    task_id,
                    branch: branch(opening),
                },
            ));
        }
    }
    for (index, tag) in tag_occurrences(inner, "<page_annotations ", "</page_annotations>") {
        if let Some(page) = parse_page_annotations(tag) {
            indexed.push((index, ContextEntry::Annotations(page)));
        }
    }
    indexed.sort_by_key(|(index, _)| *index);
    indexed.into_iter().map(|(_, entry)| entry).collect()
}

fn parse_skill_entries(inner: &str) -> Vec<SkillEntry> {
    tag_occurrences(inner, "<skill ", "/>")
        .into_iter()
        .filter_map(|(_, tag)| {
            Some(SkillEntry {
                id: attribute(tag, "id")?,
                name: attribute(tag, "name")?,
            })
        })
        .collect()
}

/// A `<tag>` block at the very start of `content`: its inner text, where the
/// block ends, and the rest after the newlines that follow it.
fn leading_block<'a>(content: &'a str, tag: &str) -> Option<(&'a str, usize, &'a str)> {
    let opening = format!("<{tag}>\n");
    if !content.starts_with(&opening) {
        return None;
    }
    let closing = format!("\n</{tag}>");
    let inner_start = opening.len();
    let closing_start = content[inner_start..].find(&closing)? + inner_start;
    let block_end = closing_start + closing.len();
    let remainder = content[block_end..].trim_start_matches('\n');
    Some((&content[inner_start..closing_start], block_end, remainder))
}

/// The context block a prompt starts with, tags included, and what follows
/// it (newlines after the block skipped).
pub fn leading_context_block(content: &str) -> Option<(&str, &str)> {
    let (_, end, rest) = leading_block(content, "context")?;
    Some((&content[..end], rest))
}

fn extract_images(content: &str, images: &mut Vec<ImageEntry>, stripped: &mut String) {
    let mut cursor = 0;
    while let Some(relative_start) = content[cursor..].find("![") {
        let start = cursor + relative_start;
        let name_start = start + 2;
        let Some(relative_name_end) = content[name_start..].find("](") else {
            break;
        };
        let name_end = name_start + relative_name_end;
        let path_start = name_end + 2;
        let Some(relative_path_end) = content[path_start..].find(')') else {
            break;
        };
        let path_end = path_start + relative_path_end;
        stripped.push_str(&content[cursor..start]);
        images.push(ImageEntry {
            name: content[name_start..name_end].to_string(),
            path: content[path_start..path_end].to_string(),
        });
        cursor = path_end + 1;
    }
    stripped.push_str(&content[cursor..]);
}

fn parse_body(content: &str) -> (Vec<ImageEntry>, String) {
    const OPEN: &str = "<external-data field=\"";
    const CLOSE: &str = "</external-data>";
    let mut images = Vec::new();
    let mut text = String::with_capacity(content.len());
    let mut cursor = 0;
    for (start, _) in content.match_indices(OPEN) {
        // The guard escapes all angle brackets. Stop at the next raw bracket
        // so a malformed field cannot swallow a later block.
        let tail = &content[start + OPEN.len()..];
        let Some(end) = tail.find('<') else {
            break;
        };
        let Some(rest) = tail[end..].strip_prefix(CLOSE) else {
            continue;
        };
        let Some((field, value)) = tail[..end].split_once("\">") else {
            continue;
        };
        if field.is_empty() || field.contains(['"', '>']) {
            continue;
        };
        // External text is literal, including image syntax and escaped tags.
        extract_images(&content[cursor..start], &mut images, &mut text);
        text.push_str(&unescape_xml_attr(value));
        cursor = content.len() - rest.len();
    }
    extract_images(&content[cursor..], &mut images, &mut text);
    (images, text.trim_matches('\n').to_owned())
}

/// A context block that ends the prompt after a blank line: its inner text
/// and the content before it.
fn trailing_context_block(content: &str) -> Option<(&str, &str)> {
    const OPENING: &str = "\n\n<context>\n";
    const CLOSING: &str = "\n</context>";
    let body = content.trim_end();
    let closing_start = body.strip_suffix(CLOSING)?.len();
    // The block may not hold another closing tag, so it opens after the last
    // one; the earliest opening there starts it.
    let floor = body[..closing_start]
        .rfind("</context>")
        .map_or(0, |index| index + "</context>".len());
    let opening_start = body[floor..closing_start].find(OPENING)? + floor;
    let inner = &body[opening_start + OPENING.len()..closing_start];
    Some((inner, &content[..opening_start]))
}

/// The prompt's markup as typed parts, and the text the person wrote.
pub fn parse_context_from_content(content: &str) -> ParsedUserContent {
    let mut context_entries = Vec::new();
    let mut skill_entries = Vec::new();
    let mut remaining = content;

    // Older external runs stored the entire guard on one line.
    if let Some((_, rest)) = content
        .strip_prefix("<context>External request.")
        .and_then(|s| s.split_once('\n'))
        .filter(|(line, _)| line.ends_with("</context>"))
    {
        remaining = rest.trim_start_matches('\n');
    }

    loop {
        if let Some((inner, _, rest)) = leading_block(remaining, "context") {
            context_entries.extend(parse_context_entries(inner));
            remaining = rest;
            continue;
        }
        if let Some((inner, _, rest)) = leading_block(remaining, "skills_context") {
            skill_entries.extend(parse_skill_entries(inner));
            remaining = rest;
            continue;
        }
        break;
    }

    if let Some((inner, before)) = trailing_context_block(remaining) {
        context_entries.extend(parse_context_entries(inner));
        remaining = before;
    }

    let (image_entries, text) = parse_body(remaining);
    ParsedUserContent {
        context_entries,
        skill_entries,
        image_entries,
        text,
    }
}

/// What copying a prompt puts on the clipboard: its text without the
/// markup, or the prompt as sent when it has no text of its own.
pub fn copy_text(content: &str) -> String {
    let text = parse_context_from_content(content).text;
    let text = text.trim();
    if text.is_empty() {
        content.to_owned()
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK_ID: &str = "6b7248a4-d95a-43e6-8206-e3a14daac4d8";

    #[test]
    fn external_requests_display_literal_values_with_either_guard() {
        for guard in [
            "<context>External request. Do local work only.</context>\n",
            "<context>\nExternal request. Do local work only.\n</context>\n",
        ] {
            let body = concat!(
                "件名 <external-data field=\"payload.title\">&lt;x&gt; &amp; &amp;lt;</external-data>\n",
                "<external-data field=\"message\">![a](b)\n&lt;/external-data&gt;</external-data>",
                "<external-data field=\"empty\"></external-data> &amp;"
            );
            let parsed = parse_context_from_content(&format!("{guard}{body}"));
            assert_eq!(
                parsed.text,
                "件名 <x> & &lt;\n![a](b)\n</external-data> &amp;"
            );
            assert!(parsed.image_entries.is_empty());
        }
    }

    #[test]
    fn malformed_external_markup_does_not_consume_following_text() {
        let content = "<context>literal</context>\n<external-data field=\"x\">未完";
        assert_eq!(parse_context_from_content(content).text, content);
        let nested = format!("{content}<external-data field=\"y\">内</external-data>後");
        assert_eq!(
            parse_context_from_content(&nested).text,
            format!("{content}内後")
        );
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(
            parse_context_from_content("hello world"),
            ParsedUserContent {
                context_entries: vec![],
                skill_entries: vec![],
                image_entries: vec![],
                text: "hello world".into(),
            }
        );
    }

    #[test]
    fn every_context_kind_keeps_order_branch_and_xml_characters() {
        let content = format!(
            "<context>\n<directory path=\"docs\" />\n<past_session task_id=\"{TASK_ID}\" branch=\"feature/x\">\n...\n</past_session>\n<file path=\"a&amp;b&lt;c&gt;d&quot;e.ts\" branch=\"main\" />\n</context>\nship it"
        );
        assert_eq!(
            parse_context_from_content(&content).context_entries,
            vec![
                ContextEntry::File {
                    path: "docs".into(),
                    is_file: false,
                    branch: None,
                },
                ContextEntry::Session {
                    task_id: TASK_ID.into(),
                    branch: Some("feature/x".into()),
                },
                ContextEntry::File {
                    path: "a&b<c>d\"e.ts".into(),
                    is_file: true,
                    branch: Some("main".into()),
                },
            ]
        );
        assert_eq!(parse_context_from_content(&content).text, "ship it");
    }

    #[test]
    fn leading_context_skills_images_and_text_parse_together() {
        let content = "<context>\n<file path=\"src/main.ts\" />\n</context>\n<skills_context>\n<skill id=\"workspace:a&amp;b&quot;c\" name=\"docs &amp; &quot;notes&quot;\" />\n</skills_context>\n![img.png](.chro-context/img.png)\nfix this";
        let parsed = parse_context_from_content(content);
        assert_eq!(
            parsed.context_entries,
            vec![ContextEntry::File {
                path: "src/main.ts".into(),
                is_file: true,
                branch: None,
            }]
        );
        assert_eq!(
            parsed.skill_entries,
            vec![SkillEntry {
                id: "workspace:a&b\"c".into(),
                name: "docs & \"notes\"".into(),
            }]
        );
        assert_eq!(
            parsed.image_entries,
            vec![ImageEntry {
                name: "img.png".into(),
                path: ".chro-context/img.png".into(),
            }]
        );
        assert_eq!(parsed.text, "fix this");
    }

    #[test]
    fn an_attribute_name_inside_another_does_not_match() {
        // `id=` must not be read out of `task_id=`.
        let content = "<skills_context>\n<skill xid=\"wrong\" id=\"right\" name=\"n\" />\n</skills_context>\nx";
        assert_eq!(
            parse_context_from_content(content).skill_entries,
            vec![SkillEntry {
                id: "right".into(),
                name: "n".into(),
            }]
        );
    }

    #[test]
    fn a_context_block_that_follows_a_slash_command_is_left_out() {
        let content =
            "/review the open PR\n\n<context>\nScheduled run. Do the work again now.\n</context>";
        let parsed = parse_context_from_content(content);
        assert_eq!(parsed.text, "/review the open PR");
        assert!(parsed.context_entries.is_empty());
    }

    #[test]
    fn a_trailing_context_block_contributes_its_entries() {
        let content = "/review\n\n<context>\n<file path=\"src/a.ts\" />\n</context>\n";
        let parsed = parse_context_from_content(content);
        assert_eq!(parsed.text, "/review");
        assert_eq!(
            parsed.context_entries,
            vec![ContextEntry::File {
                path: "src/a.ts".into(),
                is_file: true,
                branch: None,
            }]
        );
    }

    #[test]
    fn a_context_block_written_in_the_middle_of_the_text_is_kept() {
        let content = "explain\n<context>\nliteral\n</context>\nthis markup";
        assert_eq!(parse_context_from_content(content).text, content);
        let content = "a\n\n<context>\nx\n</context>\nb\n\n<context>\ny\n</context> tail";
        assert_eq!(parse_context_from_content(content).text, content);
    }

    #[test]
    fn context_that_starts_after_human_text_is_not_interpreted() {
        let content = "some text\n<context>\n<file path=\"a.ts\" />\n</context>";
        let parsed = parse_context_from_content(content);
        assert!(parsed.context_entries.is_empty());
        assert!(parsed.skill_entries.is_empty());
        assert_eq!(parsed.text, content);
    }

    #[test]
    fn malformed_image_markdown_survives_and_valid_images_are_removed_globally() {
        let content = "before ![broken](path\n![one](a.png) middle ![two](b.png)\nafter";
        let parsed = parse_context_from_content(content);
        assert_eq!(
            parsed.image_entries,
            vec![
                ImageEntry {
                    name: "broken".into(),
                    path: "path\n![one](a.png".into(),
                },
                ImageEntry {
                    name: "two".into(),
                    path: "b.png".into(),
                },
            ]
        );
        assert_eq!(parsed.text, "before  middle \nafter");
    }

    fn annotations() -> PageAnnotations {
        PageAnnotations {
            path: "docs/a&b.html".into(),
            viewport: Some(AnnotationViewport {
                width: 390,
                height: 844,
            }),
            notes: vec![PageAnnotation {
                selector: "#hero > h1".into(),
                element: "h1 \"Title\"".into(),
                text: Some("Title".into()),
                rect: AnnotationRect {
                    x: -2,
                    y: 4,
                    width: 100,
                    height: 20,
                },
                comment: "Bigger <please>".into(),
            }],
        }
    }

    #[test]
    fn page_annotations_round_trip_through_their_context_tag() {
        let page = annotations();
        let prompt = format!("<context>\n{}\n</context>\nLook", page.context_tag());
        let parsed = parse_context_from_content(&prompt);
        assert_eq!(
            parsed.context_entries,
            vec![ContextEntry::Annotations(page)]
        );
        assert_eq!(parsed.text, "Look");
    }

    #[test]
    fn annotation_labels_count_the_notes() {
        let page = annotations();
        assert_eq!(page.display_content(), "a&b.html · 1 note");
        assert_eq!(page.tooltip_content(), "1. Bigger <please>");
    }

    #[test]
    fn the_leading_context_block_is_split_from_what_follows() {
        assert_eq!(
            leading_context_block("<context>\n<file path=\"a\" />\n</context>\n\nTitle"),
            Some(("<context>\n<file path=\"a\" />\n</context>", "Title"))
        );
        assert_eq!(
            leading_context_block("Title\n<context>\nx\n</context>"),
            None
        );
        assert_eq!(leading_context_block("<context>\nunclosed"), None);
    }

    #[test]
    fn a_composed_prompt_parses_back_into_its_parts() {
        let prompt = compose_prompt(
            &[
                file_tag("src/a&b.rs", true, Some("main")),
                file_tag("docs", false, Some("")),
                session_tag(TASK_ID, None),
            ],
            &[skill_tag("workspace:review", "review \"fast\"")],
            &[("shot.png", ".chro-context/shot.png")],
            "  Fix it\n",
        );
        let parsed = parse_context_from_content(&prompt);
        assert_eq!(
            parsed.context_entries,
            vec![
                ContextEntry::File {
                    path: "src/a&b.rs".into(),
                    is_file: true,
                    branch: Some("main".into()),
                },
                ContextEntry::File {
                    path: "docs".into(),
                    is_file: false,
                    branch: None,
                },
                ContextEntry::Session {
                    task_id: TASK_ID.into(),
                    branch: None,
                },
            ]
        );
        assert_eq!(
            parsed.skill_entries,
            vec![SkillEntry {
                id: "workspace:review".into(),
                name: "review \"fast\"".into(),
            }]
        );
        assert_eq!(parsed.image_entries.len(), 1);
        assert_eq!(parsed.text, "Fix it");
        assert!(prompt.ends_with("\nFix it"));
        assert_eq!(compose_prompt(&[], &[], &[], "  "), "");
    }

    #[test]
    fn copying_takes_the_text_or_the_whole_prompt_when_there_is_none() {
        assert_eq!(
            copy_text("<context>\n<file path=\"a.rs\" />\n</context>\nFix the bug\n"),
            "Fix the bug"
        );
        let markup_only = "<context>\n<file path=\"a.rs\" />\n</context>";
        assert_eq!(copy_text(markup_only), markup_only);
    }
}
