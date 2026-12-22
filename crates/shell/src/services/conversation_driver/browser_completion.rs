//! Codex reports browser completion as a standalone control line in assistant
//! Markdown. Keep the original log and wire value intact, including on replay.

use std::sync::Arc;

use backend_protocol::{DisplayEntry, DisplayEntryKind, NormalizedEntryType, RunId};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use serde_json::Value;

pub(super) fn display_entries(run_id: RunId, values: &[Value]) -> Vec<DisplayEntry> {
    let mut rows = backend_protocol::display_entries_from_log_document(run_id, values);
    rows.retain_mut(|row| {
        let DisplayEntryKind::Normalized(entry) = Arc::make_mut(&mut row.kind) else {
            return true;
        };
        if !matches!(entry.entry_type, NormalizedEntryType::AssistantMessage) {
            return true;
        }
        let Some(text) = without_completion(&entry.content) else {
            return true;
        };
        if text.trim().is_empty() {
            return false;
        }
        entry.content = text;
        true
    });
    rows
}

fn without_completion(source: &str) -> Option<String> {
    const PREFIX: &str = "::browser-complete{title=";
    if !source.contains(PREFIX) {
        return None;
    }

    // Inspect source offsets, not rendered text: examples in code spans,
    // fenced blocks, quotes and ordinary prose must stay verbatim.
    let mut output = String::new();
    let mut kept_from = 0;
    let mut in_code = false;
    for (event, range) in Parser::new(source).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(_) if !in_code => {
                let start = range.start;
                if start < kept_from || (start != 0 && !source[..start].ends_with('\n')) {
                    continue;
                }
                let Some(rest) = source[start..].strip_prefix(PREFIX) else {
                    continue;
                };
                let line = rest.split_once('\n').map_or(rest, |(line, _)| line);
                let Some(title) = line.trim_end().strip_suffix('}') else {
                    continue;
                };
                if serde_json::from_str::<String>(title).is_err() {
                    continue;
                }
                output.push_str(&source[kept_from..start]);
                let tail = rest[line.len()..].trim_start_matches(['\r', '\n']);
                kept_from = source.len() - tail.len();
            }
            _ => {}
        }
    }
    if kept_from == 0 {
        return None;
    }
    output.push_str(&source[kept_from..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    const MARKER: &str = r#"::browser-complete{title="Stopped browser work"}"#;

    fn row(kind: &str, text: &str) -> Value {
        json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":kind},"content":text}})
    }

    #[test]
    fn hides_only_assistant_controls_and_preserves_wire_and_keys() {
        let run = RunId::from_uuid(Uuid::nil());
        let answer = "画像では「設定」で「対象が見つかりません」と出ています。";
        let values = [
            row("user_message", MARKER),
            row("assistant_message", MARKER),
            row("assistant_message", &format!("{MARKER}\r\n\r\n{answer}")),
            row("thinking", MARKER),
        ];
        let rows = display_entries(run, &values);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].normalized().unwrap().content, MARKER);
        assert_eq!(rows[1].normalized().unwrap().content, answer);
        assert_eq!(rows[1].source_index, 2);
        assert_eq!(rows[1].key, format!("{run}:entry-2"));
        assert_eq!(*rows[1].wire, values[2]);
        assert_eq!(rows[2].normalized().unwrap().content, MARKER);
    }

    #[test]
    fn keeps_examples_and_malformed_or_unrelated_lines() {
        let examples = format!(
            "前文 {MARKER}\n{MARKER} 続き\n> {MARKER}\n\n~~~text\n{MARKER}\n~~~\n\n    {MARKER}\n\n::browser-complete{{title=bad}}\n::other{{title=\"ok\"}}"
        );
        assert_eq!(without_completion(&examples), None);
        assert_eq!(without_completion(&format!("`{MARKER}`")), None);
        assert_eq!(without_completion("::browser-complete{title=\"途中"), None);
    }

    #[test]
    fn removes_multiple_controls_without_joining_paragraphs() {
        let other = r#"::browser-complete{title="確認した \"ページ\""}"#;
        let mixed = format!("前文\n\n{other}\n\n{MARKER}\n本文");
        assert_eq!(without_completion(&mixed).as_deref(), Some("前文\n\n本文"));
    }
}
