//! "Find in conversation" (SwiftUI app: ChroDomain/ConversationFind.swift;
//! desktop: use-conversation-find.ts): case-insensitive matches in the text
//! the reader sees (prompt text, assistant messages, error cards), counted
//! text node by text node in display order.
use super::markdown;
use super::prompt_content::PromptContent;
use crate::services::conversation::{Entry, EntryKind};
use std::ops::Range;

/// What an entry's text highlights: the query, and which of the entry's
/// matches is the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindHighlight {
    pub query: String,
    pub active: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Match {
    pub entry_id: String,
    /// The match's position among its entry's matches.
    pub local_index: usize,
}

/// Non-overlapping, case-insensitive occurrences of `query` in `text`, as byte ranges.
pub fn ranges(query: &str, text: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let mut chars = text[at..].char_indices();
        let mut matched = 0;
        let mut end = at;
        'outer: for (offset, c) in chars.by_ref() {
            for lower in c.to_lowercase() {
                if needle.get(matched) != Some(&lower) {
                    break 'outer;
                }
                matched += 1;
            }
            end = at + offset + c.len_utf8();
            if matched == needle.len() {
                break;
            }
        }
        if matched == needle.len() {
            found.push(at..end);
            at = end;
        } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    found
}

/// The text nodes of an entry, in the order they render.
pub fn text_nodes(kind: &EntryKind) -> Vec<String> {
    match kind {
        EntryKind::User(content) => vec![PromptContent::parse(content).text],
        EntryKind::Assistant(text) | EntryKind::Error { text, .. } => {
            markdown::text_nodes(&markdown::parse(text))
        }
        _ => Vec::new(),
    }
}

pub fn count(query: &str, nodes: &[String]) -> usize {
    nodes.iter().map(|node| ranges(query, node).len()).sum()
}

/// Every match, in display order.
pub fn matches(query: &str, entries: &[Entry]) -> Vec<Match> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .flat_map(|entry| {
            let n = count(query, &text_nodes(&entry.kind));
            (0..n).map(|local_index| Match {
                entry_id: entry.id.clone(),
                local_index,
            })
        })
        .collect()
}

/// `{current}/{total}`, with nothing found reading `0/0`.
pub fn counter(current: usize, total: usize) -> String {
    if total == 0 {
        "0/0".to_owned()
    } else {
        format!("{}/{total}", current + 1)
    }
}

/// The next match index, wrapping both ways.
pub fn step(current: usize, delta: isize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let total = total as isize;
    ((current as isize + delta) % total + total) as usize % total as usize
}

/// How far into its row a match sits, as a share of the row's text: the row
/// is scrolled so the match lands near the middle of the screen.
pub fn position_in_entry(query: &str, kind: &EntryKind, local_index: usize) -> f32 {
    let nodes = text_nodes(kind);
    let total: usize = nodes.iter().map(String::len).sum();
    if total == 0 {
        return 0.;
    }
    let mut before = 0;
    let mut seen = 0;
    for node in &nodes {
        let found = ranges(query, node);
        if local_index < seen + found.len() {
            return (before + found[local_index - seen].start) as f32 / total as f32;
        }
        seen += found.len();
        before += node.len();
    }
    1.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.into(),
            run_id: "r".into(),
            timestamp: None,
            kind,
        }
    }

    #[test]
    fn matches_ignore_case_and_never_overlap() {
        assert_eq!(ranges("aa", "aAaA"), [0..2, 2..4]);
        assert_eq!(ranges("ü", "Über über"), [0..2, 6..8]);
        assert!(ranges("  ", "text").is_empty());
        assert_eq!(ranges("needle", "no"), Vec::<Range<usize>>::new());
    }

    #[test]
    fn matches_count_what_the_reader_sees_in_display_order() {
        let entries = [
            entry(
                "p",
                EntryKind::User(
                    "<context>\n<file path=\"bug.rs\" />\n</context>\nFix the bug".into(),
                ),
            ),
            entry(
                "a",
                EntryKind::Assistant("The **bug** was in `bug.rs`.\n\n```\nbug\n```".into()),
            ),
            entry("t", EntryKind::Thinking("bug".into())),
        ];
        let found = matches("BUG", &entries);
        let ids: Vec<(&str, usize)> = found
            .iter()
            .map(|m| (m.entry_id.as_str(), m.local_index))
            .collect();
        assert_eq!(ids, [("p", 0), ("a", 0), ("a", 1), ("a", 2)]);
        assert_eq!(counter(0, 0), "0/0");
        assert_eq!(counter(1, 4), "2/4");
        assert_eq!(step(0, -1, 4), 3);
        assert_eq!(step(3, 1, 4), 0);
        assert_eq!(step(2, 1, 0), 0);
        let middle = position_in_entry("bug", &entries[1].kind, 1);
        assert!(middle > 0. && middle < 1., "{middle}");
    }
}
