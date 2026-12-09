//! A prompt split into its pills and its text (SwiftUI app:
//! ChroDomain/PromptContent.swift; desktop: parseContextFromContent).
use regex::Regex;
use std::sync::LazyLock;

/// One comment pinned on an element of a rendered page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageAnnotation {
    pub selector: String,
    pub element: String,
    pub comment: String,
}

/// A pill above a prompt's text: what the composer attached to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment {
    File {
        path: String,
        is_directory: bool,
    },
    Session {
        task_id: String,
    },
    Skill {
        name: String,
    },
    Image {
        name: String,
        path: String,
    },
    /// Page annotations on a document: the prompt shows them as one card.
    Annotations {
        path: String,
        notes: Vec<PageAnnotation>,
    },
}

impl Attachment {
    /// The pill's text.
    pub fn label(&self) -> String {
        match self {
            Self::File { path, .. } => basename(path).to_owned(),
            Self::Session { task_id } => task_id.chars().take(8).collect(),
            Self::Skill { name } => format!("#{name}"),
            Self::Image { name, .. } => name.clone(),
            Self::Annotations { path, notes } => {
                format!("{} notes on {}", notes.len(), basename(path))
            }
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContent {
    pub attachments: Vec<Attachment>,
    pub text: String,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static CONTEXT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^<context>\n([\s\S]*?)\n</context>"));
static SKILLS_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^<skills_context>\n([\s\S]*?)\n</skills_context>"));
/// A context block that ends the prompt after a blank line: the server puts a
/// scheduled run's instruction there when the prompt is a slash command.
static TRAILING_CONTEXT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\n\n<context>\n([\s\S]*?)\n</context>\s*$"));
static FILE_TAG: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"<(file|directory)\s+path="([^"]*?)"(?:\s+branch="([^"]*?)")?\s*/>"#));
static SESSION_TAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"<past_session\s+task_id="([^"]*?)"(?:\s+branch="([^"]*?)")?\s*>([\s\S]*?)</past_session>"#,
    )
});
static ANNOTATIONS_TAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"<page_annotations\s+path="([^"]*?)"(?:\s+viewport="(\d+)x(\d+)")?\s*>([\s\S]*?)</page_annotations>"#,
    )
});
static ANNOTATION_TAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"<annotation\s+n="\d+"\s+selector="([^"]*?)"\s+rect="(-?\d+),(-?\d+),(\d+),(\d+)"\s*>([\s\S]*?)</annotation>"#,
    )
});
static ELEMENT_TAG: LazyLock<Regex> = LazyLock::new(|| regex(r"<element>([\s\S]*?)</element>"));
static COMMENT_TAG: LazyLock<Regex> = LazyLock::new(|| regex(r"<comment>([\s\S]*?)</comment>"));
static SKILL_TAG: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"<skill\s+id="([^"]*?)"\s+name="([^"]*?)"\s*/>"#));
static IMAGE_MARKDOWN: LazyLock<Regex> = LazyLock::new(|| regex(r"!\[([^\]]*)\]\(([^)]+)\)"));

impl PromptContent {
    pub fn parse(content: &str) -> Self {
        let mut context = Vec::new();
        let mut skills = Vec::new();
        let mut remaining = content.to_owned();
        loop {
            if let Some((inner, rest)) = leading_block(&CONTEXT_BLOCK, &remaining) {
                context.extend(context_entries(&inner));
                remaining = rest;
            } else if let Some((inner, rest)) = leading_block(&SKILLS_BLOCK, &remaining) {
                skills.extend(SKILL_TAG.captures_iter(&inner).map(|c| Attachment::Skill {
                    name: unescape(&c[2]),
                }));
                remaining = rest;
            } else {
                break;
            }
        }
        if let Some(trailing) = TRAILING_CONTEXT_BLOCK.captures(&remaining) {
            let whole = trailing.get(0).expect("the match").start();
            context.extend(context_entries(&trailing[1]));
            remaining.truncate(whole);
        }
        let mut images = Vec::new();
        let mut text = String::new();
        let mut cursor = 0;
        for image in IMAGE_MARKDOWN.captures_iter(&remaining) {
            let whole = image.get(0).expect("the match");
            text.push_str(&remaining[cursor..whole.start()]);
            images.push(Attachment::Image {
                name: image[1].to_owned(),
                path: image[2].to_owned(),
            });
            cursor = whole.end();
        }
        text.push_str(&remaining[cursor..]);
        let text = text.trim_matches('\n').to_owned();
        context.extend(skills);
        context.extend(images);
        Self {
            attachments: context,
            text,
        }
    }

    /// The attachments drawn as pills; annotations have their cards.
    pub fn pills(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments
            .iter()
            .filter(|a| !matches!(a, Attachment::Annotations { .. }))
    }

    pub fn annotation_cards(&self) -> impl Iterator<Item = (&str, &[PageAnnotation])> {
        self.attachments.iter().filter_map(|a| match a {
            Attachment::Annotations { path, notes } => Some((path.as_str(), notes.as_slice())),
            _ => None,
        })
    }

    /// What copying a prompt puts on the clipboard: its text without the markup.
    pub fn copy_text(content: &str) -> String {
        let text = Self::parse(content).text.trim().to_owned();
        if text.is_empty() {
            content.to_owned()
        } else {
            text
        }
    }
}

fn leading_block(pattern: &Regex, text: &str) -> Option<(String, String)> {
    let captures = pattern.captures(text)?;
    let end = captures.get(0)?.end();
    Some((
        captures[1].to_owned(),
        text[end..].trim_start_matches('\n').to_owned(),
    ))
}

fn context_entries(inner: &str) -> Vec<Attachment> {
    let mut indexed: Vec<(usize, Attachment)> = Vec::new();
    for c in FILE_TAG.captures_iter(inner) {
        indexed.push((
            c.get(0).expect("the match").start(),
            Attachment::File {
                path: unescape(&c[2]),
                is_directory: &c[1] == "directory",
            },
        ));
    }
    for c in SESSION_TAG.captures_iter(inner) {
        indexed.push((
            c.get(0).expect("the match").start(),
            Attachment::Session {
                task_id: unescape(&c[1]),
            },
        ));
    }
    for c in ANNOTATIONS_TAG.captures_iter(inner) {
        let notes = ANNOTATION_TAG
            .captures_iter(&c[4])
            .filter_map(|note| {
                let comment = COMMENT_TAG.captures(&note[6])?[1].to_owned();
                Some(PageAnnotation {
                    selector: unescape(&note[1]),
                    element: unescape(
                        ELEMENT_TAG
                            .captures(&note[6])
                            .map(|e| e[1].to_owned())
                            .as_deref()
                            .unwrap_or_default(),
                    ),
                    comment: unescape(&comment),
                })
            })
            .collect();
        indexed.push((
            c.get(0).expect("the match").start(),
            Attachment::Annotations {
                path: unescape(&c[1]),
                notes,
            },
        ));
    }
    indexed.sort_by_key(|(offset, _)| *offset);
    indexed.into_iter().map(|(_, a)| a).collect()
}

fn unescape(value: &str) -> String {
    value
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_skills_and_images_become_pills_before_the_text() {
        let prompt = "<context>\n<file path=\"src/a&amp;b.rs\" />\n<past_session task_id=\"abcdef1234\">\nnote\n</past_session>\n<directory path=\"docs\" />\n</context>\n<skills_context>\n<skill id=\"s1\" name=\"review\" />\n</skills_context>\n![shot.png](/tmp/shot.png)\nFix the bug\n";
        let content = PromptContent::parse(prompt);
        assert_eq!(content.text, "Fix the bug");
        let labels: Vec<String> = content.pills().map(Attachment::label).collect();
        assert_eq!(
            labels,
            ["a&b.rs", "abcdef12", "docs", "#review", "shot.png"]
        );
        assert_eq!(PromptContent::copy_text(prompt), "Fix the bug");
    }

    #[test]
    fn annotations_are_cards_and_a_trailing_context_is_read() {
        let prompt = "Look\n\n<context>\n<page_annotations path=\"a/page.html\" viewport=\"390x844\">\n<annotation n=\"1\" selector=\"#hero\" rect=\"0,0,10,10\">\n<element>h1</element>\n<comment>Bigger</comment>\n</annotation>\n</page_annotations>\n</context>\n";
        let content = PromptContent::parse(prompt);
        assert_eq!(content.text, "Look");
        assert_eq!(content.pills().count(), 0);
        let cards: Vec<_> = content.annotation_cards().collect();
        assert_eq!(cards[0].0, "a/page.html");
        assert_eq!(cards[0].1[0].comment, "Bigger");
        assert_eq!(content.attachments[0].label(), "1 notes on page.html");
    }

    #[test]
    fn a_prompt_of_only_markup_copies_as_sent() {
        let prompt = "<context>\n<file path=\"a.rs\" />\n</context>";
        assert_eq!(PromptContent::parse(prompt).text, "");
        assert_eq!(PromptContent::copy_text(prompt), prompt);
    }
}
