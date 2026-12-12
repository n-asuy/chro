//! A prompt as the phone shows it: pills above its text and a card per
//! annotation pass. The markup's grammar is the shared
//! `domain_rules::prompt_markup`.
use domain_rules::prompt_markup::{
    basename, parse_context_from_content, ContextEntry, PageAnnotation,
};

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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContent {
    /// Context entries in order, then skills, then images.
    pub attachments: Vec<Attachment>,
    pub text: String,
}

impl PromptContent {
    pub fn parse(content: &str) -> Self {
        let parsed = parse_context_from_content(content);
        let context = parsed.context_entries.into_iter().map(|entry| match entry {
            ContextEntry::File { path, is_file, .. } => Attachment::File {
                path,
                is_directory: !is_file,
            },
            ContextEntry::Session { task_id, .. } => Attachment::Session { task_id },
            ContextEntry::Annotations(page) => Attachment::Annotations {
                path: page.path,
                notes: page.notes,
            },
        });
        let skills = parsed
            .skill_entries
            .into_iter()
            .map(|skill| Attachment::Skill { name: skill.name });
        let images = parsed
            .image_entries
            .into_iter()
            .map(|image| Attachment::Image {
                name: image.name,
                path: image.path,
            });
        Self {
            attachments: context.chain(skills).chain(images).collect(),
            text: parsed.text,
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
}
