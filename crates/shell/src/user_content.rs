//! Lossless parsing of the self-describing context markup embedded at the
//! start of a user prompt. This is the native equivalent of the pinned
//! renderer's `parseContextFromContent`; presentation code consumes the typed
//! parts and never exposes the internal XML-like transport to the user.

use crate::drafts::{AnnotationRect, AnnotationViewport, PageAnnotation, PageAnnotations};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextEntry {
    File {
        path: String,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUserContent {
    pub context_entries: Vec<ContextEntry>,
    pub skill_entries: Vec<SkillEntry>,
    pub image_entries: Vec<ImageEntry>,
    pub text: String,
}

fn unescape_xml_attr(value: &str) -> String {
    value
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let marker = format!("{name}=\"");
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

fn parse_context_entries(inner: &str) -> Vec<ContextEntry> {
    let mut indexed = Vec::new();
    for (index, tag) in tag_occurrences(inner, "<file ", "/>") {
        if let Some(path) = attribute(tag, "path") {
            indexed.push((
                index,
                ContextEntry::File {
                    path,
                    is_file: true,
                    branch: attribute(tag, "branch").filter(|value| !value.is_empty()),
                },
            ));
        }
    }
    for (index, tag) in tag_occurrences(inner, "<directory ", "/>") {
        if let Some(path) = attribute(tag, "path") {
            indexed.push((
                index,
                ContextEntry::File {
                    path,
                    is_file: false,
                    branch: attribute(tag, "branch").filter(|value| !value.is_empty()),
                },
            ));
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
                    branch: attribute(opening, "branch").filter(|value| !value.is_empty()),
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

fn consume_leading_block<'a>(content: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let opening = format!("<{tag}>\n");
    if !content.starts_with(&opening) {
        return None;
    }
    let closing = format!("\n</{tag}>");
    let inner_start = opening.len();
    let closing_start = content[inner_start..].find(&closing)? + inner_start;
    let remainder_start = closing_start + closing.len();
    let remainder = content[remainder_start..].trim_start_matches('\n');
    Some((&content[inner_start..closing_start], remainder))
}

fn extract_images(content: &str) -> (Vec<ImageEntry>, String) {
    let mut images = Vec::new();
    let mut stripped = String::with_capacity(content.len());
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
    let text = stripped
        .trim_start_matches('\n')
        .trim_end_matches('\n')
        .to_string();
    (images, text)
}

/// A context block that ends the prompt after a blank line. The server puts a
/// scheduled run's instruction there when the prompt is a slash command, which
/// only works as the first thing in a prompt. Returns the block's inner text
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

pub fn parse_context_from_content(content: &str) -> ParsedUserContent {
    let mut context_entries = Vec::new();
    let mut skill_entries = Vec::new();
    let mut remaining = content;

    loop {
        if let Some((inner, rest)) = consume_leading_block(remaining, "context") {
            context_entries.extend(parse_context_entries(inner));
            remaining = rest;
            continue;
        }
        if let Some((inner, rest)) = consume_leading_block(remaining, "skills_context") {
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

    let (image_entries, text) = extract_images(remaining);
    ParsedUserContent {
        context_entries,
        skill_entries,
        image_entries,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK_ID: &str = "6b7248a4-d95a-43e6-8206-e3a14daac4d8";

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
    fn every_original_context_kind_keeps_order_branch_and_xml_characters() {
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
    fn a_context_block_that_follows_a_slash_command_is_left_out() {
        // A scheduled run's instruction goes last when the prompt is a command.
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
}
