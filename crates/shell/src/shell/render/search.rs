use gpui::HighlightStyle;
use ui_core::i18n::Locale;

use crate::palette as p;
use crate::shell::conversation::{tool_action_summary, tool_status_presentation};
use crate::shell::text_util::utf16_offset_to_byte;
use domain_rules::prompt_markup::{parse_context_from_content, ContextEntry};

pub(in crate::shell) fn search_highlighted_text(
    text: &str,
    ranges: &[[u32; 2]],
) -> gpui::AnyElement {
    let highlights = ranges
        .iter()
        .filter_map(|[start, end]| {
            let start = utf16_offset_to_byte(text, *start as usize);
            let end = utf16_offset_to_byte(text, *end as usize);
            (end > start).then_some((
                start..end,
                HighlightStyle {
                    background_color: Some(p::primary_alpha(0.25).into()),
                    color: Some(p::text().into()),
                    ..Default::default()
                },
            ))
        })
        .collect::<Vec<_>>();
    crate::document_selection::highlighted_text(text, highlights)
}

pub(in crate::shell) fn display_entry_search_text(
    entry: &backend_protocol::DisplayEntry,
    locale: Locale,
) -> String {
    match entry.kind.as_ref() {
        backend_protocol::DisplayEntryKind::Normalized(normalized) => {
            use backend_protocol::NormalizedEntryType;
            match &normalized.entry_type {
                NormalizedEntryType::UserMessage => {
                    let parsed = parse_context_from_content(&normalized.content);
                    let mut visible = parsed
                        .context_entries
                        .into_iter()
                        .map(|entry| match entry {
                            ContextEntry::File { path, .. } => {
                                path.rsplit('/').next().unwrap_or(&path).to_string()
                            }
                            ContextEntry::Session { task_id, .. } => {
                                task_id.chars().take(8).collect()
                            }
                            ContextEntry::Annotations(page) => page.display_content(),
                        })
                        .chain(
                            parsed
                                .skill_entries
                                .into_iter()
                                .map(|skill| format!("#{}", skill.name)),
                        )
                        .chain(parsed.image_entries.into_iter().map(|image| {
                            if image.name.is_empty() {
                                image.path.rsplit('/').next().unwrap_or("image").to_string()
                            } else {
                                image.name
                            }
                        }))
                        .collect::<Vec<_>>();
                    visible.push(parsed.text);
                    visible.join("\n")
                }
                NormalizedEntryType::ToolUse {
                    tool_name,
                    action_type,
                    status,
                } => {
                    let (summary, detail) = tool_action_summary(action_type, tool_name, locale);
                    let (status, _) = tool_status_presentation(status, locale);
                    [tool_name.clone(), summary, detail, status.to_string()]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                NormalizedEntryType::Unknown => entry.wire.to_string(),
                _ => normalized.content.clone(),
            }
        }
        backend_protocol::DisplayEntryKind::Stdout(text)
        | backend_protocol::DisplayEntryKind::Stderr(text) => text.clone(),
        backend_protocol::DisplayEntryKind::Diagnostic { label, detail } => {
            format!("{label}\n{detail}")
        }
    }
}
