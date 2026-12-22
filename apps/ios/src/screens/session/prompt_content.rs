//! A prompt as the phone shows it: pills above its text and a card per
//! annotation pass. The markup's grammar is the shared
//! `domain_rules::prompt_markup`.
//!
//! The words of the text that name a file, a folder or a skill are found here
//! too, and once one is known to exist the text shows its short name in its
//! place (`demo-review/SKILL.md`, `main.rs:12`). The prompt itself is never
//! changed: find counts matches in it and Copy copies it.
use crate::services::conversation::links::{looks_like_file_path, web_address};
use domain_rules::prompt_markup::{
    basename, parse_context_from_content, ContextEntry, PageAnnotation,
};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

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
        /// The desktop's id; the name again in a prompt shown before the desktop answered.
        id: String,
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
            Self::Skill { name, .. } => format!("#{name}"),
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
            .map(|skill| Attachment::Skill {
                id: skill.id,
                name: skill.name,
            });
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

/// A word of a prompt's text that may name a file, a folder or a skill: the
/// spellings to ask about, longest first, all starting where the word does.
/// A path written straight before Japanese (`仕様.mdを`) has the whole word
/// and the part up to its extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub spellings: Vec<Range<usize>>,
}

/// Characters that end a word besides spaces: brackets, quotes and the
/// Japanese punctuation a path is written between.
const SEPARATORS: &str =
    "()[]{}<>\"'`,;|（）［］｛｝「」『』【】〈〉《》〔〕、。，；：！？“”‘’\u{3000}";
/// Sentence punctuation after a path.
const TRAILING: &[char] = &['.', ',', ':', ';', '!', '?', '*'];
/// A prompt names at most this many things (each costs a probe).
const MAX_MENTIONS: usize = 64;

/// The mentions in `text`, in order; fenced code blocks and web addresses name nothing.
pub fn mentions(text: &str) -> Vec<Mention> {
    let mut found = Vec::new();
    for (start, end) in words(text) {
        if found.len() == MAX_MENTIONS {
            break;
        }
        let word = &text[start..end];
        let mut spellings = Vec::new();
        if names_a_path(word) {
            spellings.push(start..end);
        }
        spellings.extend(
            extension_ends(word)
                .into_iter()
                .rev()
                .filter(|&len| len < word.len() && names_a_path(&word[..len]))
                .map(|len| start..start + len),
        );
        if !spellings.is_empty() {
            found.push(Mention { spellings });
        }
    }
    found
}

fn names_a_path(word: &str) -> bool {
    looks_like_file_path(word) && web_address(word).is_none()
}

/// The words of `text` outside fenced code blocks, by byte range, with the
/// punctuation around them left out.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut words = Vec::new();
    let mut in_fence = false;
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let fence = line.trim_start_matches(' ');
        let is_fence =
            line.len() - fence.len() <= 3 && (fence.starts_with("```") || fence.starts_with("~~~"));
        if is_fence {
            in_fence = !in_fence;
        } else if !in_fence {
            let mut start = None;
            for (offset, c) in line.char_indices().chain([(line.len(), ' ')]) {
                let at = line_start + offset;
                if c.is_whitespace() || SEPARATORS.contains(c) {
                    if let Some(begin) = start.take() {
                        if let Some(word) = trimmed_word(text, begin, at) {
                            words.push(word);
                        }
                    }
                } else if start.is_none() {
                    start = Some(at);
                }
            }
        }
        line_start += line.len();
    }
    words
}

fn trimmed_word(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let word = &text[start..end];
    let tail = word.trim_end_matches(TRAILING);
    let head = tail.trim_start_matches('*');
    let start = start + (tail.len() - head.len());
    (!head.is_empty()).then_some((start, start + head.len()))
}

/// Where a word's file extension (and position) ends right before a non-ASCII
/// character, by length from the word's start, shortest first.
fn extension_ends(word: &str) -> Vec<usize> {
    static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\.[A-Za-z0-9]{1,12}(?::\d+(?::\d+)?)?$").expect("the pattern compiles")
    });
    word.char_indices()
        .filter(|(at, c)| *at > 0 && !c.is_ascii() && EXTENSION.is_match(&word[..*at]))
        .map(|(at, _)| at)
        .collect()
}

/// What a resolved mention shows in place of its spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The spelling's range in the prompt's text.
    pub range: Range<usize>,
    pub label: String,
}

/// The short names of resolved mentions: the last step of each path, two
/// for a skill's `SKILL.md` (its package folder tells skills apart), more
/// where two different paths of one prompt would read the same, and the line
/// after it.
pub fn short_labels(spellings: &[&str]) -> Vec<String> {
    let parts: Vec<(Vec<&str>, &str)> = spellings
        .iter()
        .map(|spelling| {
            let (path, position) = split_position(spelling);
            let steps: Vec<&str> = path
                .trim_end_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            (steps, position)
        })
        .collect();
    let mut taken: Vec<usize> = parts
        .iter()
        .map(|(steps, _)| {
            let min = if steps.last() == Some(&"SKILL.md") {
                2
            } else {
                1
            };
            min.min(steps.len().max(1))
        })
        .collect();
    let label = |n: usize, taken: &[usize]| {
        let (steps, _) = &parts[n];
        steps[steps.len().saturating_sub(taken[n])..].join("/")
    };
    let path_of = |n: usize| parts[n].0.join("/");
    // Grow the clashing names until they differ or show their whole path.
    loop {
        let names: Vec<String> = (0..spellings.len()).map(|n| label(n, &taken)).collect();
        let growing: Vec<usize> = (0..spellings.len())
            .filter(|&n| taken[n] < parts[n].0.len())
            .filter(|&n| {
                (0..spellings.len()).any(|m| names[m] == names[n] && path_of(m) != path_of(n))
            })
            .collect();
        if growing.is_empty() {
            break;
        }
        for n in growing {
            taken[n] += 1;
        }
    }
    (0..spellings.len())
        .map(|n| format!("{}{}", label(n, &taken), parts[n].1))
        .collect()
}

/// `path:12:3` as (`path`, `:12:3`).
fn split_position(spelling: &str) -> (&str, &str) {
    let mut path = spelling;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            Some((head, tail))
                if !head.is_empty()
                    && !tail.is_empty()
                    && tail.bytes().all(|b| b.is_ascii_digit()) =>
            {
                path = head
            }
            _ => break,
        }
    }
    (path, &spelling[path.len()..])
}

/// A prompt's text as shown: each resolved mention replaced by its label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayText {
    pub text: String,
    /// Where each mention's label is in `text`, in the order given.
    pub links: Vec<Range<usize>>,
    /// Each mention's range in the prompt, beside `links`.
    sources: Vec<Range<usize>>,
}

impl DisplayText {
    /// `shown` are ordered and do not overlap.
    pub fn new(text: &str, shown: &[Shown]) -> Self {
        let mut display = String::with_capacity(text.len());
        let mut links = Vec::with_capacity(shown.len());
        let mut at = 0;
        for mention in shown {
            display.push_str(&text[at..mention.range.start]);
            let start = display.len();
            display.push_str(&mention.label);
            links.push(start..display.len());
            at = mention.range.end;
        }
        display.push_str(&text[at..]);
        Self {
            text: display,
            links,
            sources: shown.iter().map(|m| m.range.clone()).collect(),
        }
    }

    /// Where `range` of the prompt shows: a part of a mention shows as its whole label.
    pub fn display_range(&self, range: Range<usize>) -> Range<usize> {
        self.position(range.start, false)..self.position(range.end, true)
    }

    fn position(&self, at: usize, is_end: bool) -> usize {
        let mut shift = 0isize;
        for (source, link) in self.sources.iter().zip(&self.links) {
            if at <= source.start {
                break;
            }
            if at < source.end {
                return if is_end { link.end } else { link.start };
            }
            shift += link.len() as isize - source.len() as isize;
        }
        at.saturating_add_signed(shift)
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

    fn spelled(text: &str) -> Vec<Vec<&str>> {
        mentions(text)
            .into_iter()
            .map(|m| m.spellings.into_iter().map(|r| &text[r]).collect())
            .collect()
    }

    #[test]
    fn mentions_are_found_between_full_width_brackets_japanese_and_punctuation() {
        assert_eq!(
            spelled("（~/.agents/skills/demo-review/SKILL.md）を見て"),
            [["~/.agents/skills/demo-review/SKILL.md"]]
        );
        assert_eq!(
            spelled("docs/設計/仕様.mdを読んで、src/main.rs:12 と `lib/a.rs`。"),
            vec![
                vec!["docs/設計/仕様.mdを読んで", "docs/設計/仕様.md"],
                vec!["src/main.rs:12"],
                vec!["lib/a.rs"],
            ]
        );
        assert_eq!(
            spelled("See README.md, then **docs/a.md**. Done: x.rs:3:9!"),
            [["README.md"], ["docs/a.md"], ["x.rs:3:9"]]
        );
    }

    #[test]
    fn code_fences_and_web_addresses_name_nothing() {
        let text = "Open https://x.dev/a.md and www.example.com/a.html\n```\nsrc/in_fence.rs\n```\nafter.rs";
        assert_eq!(spelled(text), [["after.rs"]]);
        assert!(mentions("plain words only").is_empty());
    }

    #[test]
    fn short_labels_keep_lines_and_tell_same_names_apart() {
        assert_eq!(
            short_labels(&[
                "src/main.rs:12",
                "~/.agents/skills/demo-review/SKILL.md",
                "docs/",
                "README.md",
                ".claude/skills/release/SKILL.md:3",
            ]),
            [
                "main.rs:12",
                "demo-review/SKILL.md",
                "docs",
                "README.md",
                "release/SKILL.md:3"
            ]
        );
        assert_eq!(
            short_labels(&["a/mod.rs", "b/mod.rs:4", "a/mod.rs"]),
            ["a/mod.rs", "b/mod.rs:4", "a/mod.rs"]
        );
        assert_eq!(
            short_labels(&[
                "/repo/.claude/skills/demo-review/SKILL.md",
                "~/.agents/skills/demo-review/SKILL.md",
            ]),
            [
                ".claude/skills/demo-review/SKILL.md",
                ".agents/skills/demo-review/SKILL.md"
            ]
        );
    }

    #[test]
    fn the_display_keeps_find_matches_on_what_they_matched() {
        let text = "Read （~/.agents/skills/demo-review/SKILL.md） and src/main.rs:12 now";
        let skill = text.find('~').unwrap()..text.find('）').unwrap();
        let file = text.find("src").unwrap()..text.find(" now").unwrap();
        let display = DisplayText::new(
            text,
            &[
                Shown {
                    range: skill.clone(),
                    label: "demo-review/SKILL.md".into(),
                },
                Shown {
                    range: file.clone(),
                    label: "main.rs:12".into(),
                },
            ],
        );
        assert_eq!(
            display.text,
            "Read （demo-review/SKILL.md） and main.rs:12 now"
        );
        let shown = |r: Range<usize>| display.text[r].to_owned();
        assert_eq!(shown(display.links[0].clone()), "demo-review/SKILL.md");
        assert_eq!(shown(display.links[1].clone()), "main.rs:12");
        // A match hidden inside a short name lights the whole name; others keep their words.
        let agents = text.find(".agents").unwrap();
        assert_eq!(
            shown(display.display_range(agents..agents + 7)),
            "demo-review/SKILL.md"
        );
        let now = text.find("now").unwrap();
        assert_eq!(shown(display.display_range(now..now + 3)), "now");
        assert_eq!(shown(display.display_range(0..4)), "Read");
        let and = text.find("and").unwrap();
        assert_eq!(shown(display.display_range(and..and + 3)), "and");
        assert_eq!(DisplayText::new(text, &[]).text, text);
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
