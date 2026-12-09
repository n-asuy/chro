use std::ops::Range;

use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Window};

use crate::icons::icon;
use crate::palette as p;
use crate::services::ComposerSuggestionKind;

pub(in crate::shell) fn composer_tools_row(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    trailing_chevron: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(30.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .text_size(px(13.0))
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()))
        .on_click(on_click)
        .child(icon(icon_name, 16.0, p::muted()))
        .child(div().min_w_0().flex_1().child(label))
        .when(trailing_chevron, |row| {
            row.child(icon("chevron-right", 14.0, p::muted()))
        })
        .into_any_element()
}

pub(in crate::shell) fn composer_task_message_mode(
    selected_run_id: Option<backend_protocol::RunId>,
    runs_loading: bool,
) -> backend_protocol::TaskMessageMode {
    // Capture mode at submit time so a later stream update cannot turn a
    // queued new attempt into a continuation.
    if selected_run_id.is_some() || runs_loading {
        backend_protocol::TaskMessageMode::Auto
    } else {
        backend_protocol::TaskMessageMode::New
    }
}

#[cfg(test)]
pub(in crate::shell) fn composer_trigger(text: &str) -> Option<(ComposerSuggestionKind, String)> {
    composer_trigger_at(text, text.len()).map(|(kind, query, _)| (kind, query))
}

pub(in crate::shell) fn composer_trigger_at(
    text: &str,
    cursor: usize,
) -> Option<(ComposerSuggestionKind, String, Range<usize>)> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let text_before_cursor = &text[..cursor];
    // The original checks @ first, using the nearest non-whitespace suffix.
    if let Some(at_index) = text_before_cursor.rfind('@') {
        let query = &text_before_cursor[at_index + 1..];
        if !query.chars().any(char::is_whitespace) {
            return Some((
                ComposerSuggestionKind::At,
                query.to_string(),
                at_index..cursor,
            ));
        }
    }

    let line_start = text_before_cursor.rfind('\n').map_or(0, |index| index + 1);
    let current_line = &text_before_cursor[line_start..];
    let query = current_line.strip_prefix('/')?;
    (!query.chars().any(char::is_whitespace)).then(|| {
        (
            ComposerSuggestionKind::Skill,
            query.to_string(),
            line_start..cursor,
        )
    })
}

pub(in crate::shell) fn remove_composer_trigger(
    text: &str,
    kind: ComposerSuggestionKind,
) -> String {
    let trigger_start = match kind {
        ComposerSuggestionKind::At => text.rfind('@'),
        ComposerSuggestionKind::Skill => {
            let line_start = text.rfind('\n').map_or(0, |index| index + 1);
            text[line_start..].starts_with('/').then_some(line_start)
        }
    };
    let Some(trigger_start) = trigger_start else {
        return text.to_string();
    };
    replace_composer_trigger_range(text, trigger_start..text.len()).0
}

pub(in crate::shell) fn replace_composer_trigger_range(
    text: &str,
    range: Range<usize>,
) -> (String, usize) {
    if range.start > range.end
        || range.end > text.len()
        || !text.is_char_boundary(range.start)
        || !text.is_char_boundary(range.end)
    {
        return (text.to_string(), text.len());
    }
    let mut replacement = String::with_capacity(text.len() - range.len() + 1);
    replacement.push_str(&text[..range.start]);
    replacement.push(' ');
    let cursor = replacement.len();
    replacement.push_str(&text[range.end..]);
    (replacement, cursor)
}

pub(in crate::shell) fn insert_composer_atom_space(
    text: &str,
    cursor: usize,
) -> (String, usize, usize) {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return (text.to_string(), text.len(), text.len());
    }
    let mut replacement = String::with_capacity(text.len() + 1);
    replacement.push_str(&text[..cursor]);
    replacement.push(' ');
    replacement.push_str(&text[cursor..]);
    (replacement, cursor + 1, cursor)
}

pub(in crate::shell) fn composer_view_query<'a>(
    setting_view: bool,
    trigger_query: &'a str,
    setting_filter: &'a str,
) -> &'a str {
    if setting_view {
        setting_filter
    } else {
        trigger_query
    }
}

pub(in crate::shell) fn remove_composer_setting_trigger(
    text: &str,
    range: Range<usize>,
) -> (String, usize) {
    if range.start > range.end
        || range.end > text.len()
        || !text.is_char_boundary(range.start)
        || !text.is_char_boundary(range.end)
    {
        return (text.to_string(), text.len());
    }
    (
        format!("{}{}", &text[..range.start], &text[range.end..]),
        range.start,
    )
}

pub(in crate::shell) fn append_composer_annotation_space(text: &str) -> (String, usize, usize) {
    let mut replacement = text.to_string();
    if !replacement.is_empty() && !replacement.ends_with(char::is_whitespace) {
        replacement.push(' ');
    }
    let anchor = replacement.len();
    replacement.push(' ');
    let cursor = replacement.len();
    (replacement, cursor, anchor)
}

pub(in crate::shell) fn composer_has_destination(
    has_project: bool,
    has_path: bool,
    has_task: bool,
) -> bool {
    has_project || has_path || has_task
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ExecutionTrayKind {
    /// A chat on a surface that chooses its own project: only that choice.
    ProjectOnly,
    Initialize,
    Branches,
}

/// What decides whether a composer shows its new-session tray.
#[derive(Clone, Copy, Debug)]
pub(in crate::shell) struct ExecutionTrayInput {
    pub new_session: bool,
    pub pending: bool,
    pub general: bool,
    pub repository: bool,
    /// The surface has no project heading, so the tray offers the project.
    pub picks_project: bool,
}

pub(in crate::shell) fn execution_tray_kind(
    input: ExecutionTrayInput,
) -> Option<ExecutionTrayKind> {
    if !input.new_session || input.pending {
        None
    } else if input.general {
        input
            .picks_project
            .then_some(ExecutionTrayKind::ProjectOnly)
    } else if input.repository {
        Some(ExecutionTrayKind::Branches)
    } else {
        Some(ExecutionTrayKind::Initialize)
    }
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    fn tray(
        new_session: bool,
        pending: bool,
        general: bool,
        repository: bool,
        picks_project: bool,
    ) -> Option<ExecutionTrayKind> {
        execution_tray_kind(ExecutionTrayInput {
            new_session,
            pending,
            general,
            repository,
            picks_project,
        })
    }

    #[test]
    fn only_new_non_general_projects_offer_repository_initialization() {
        assert_eq!(
            tray(true, false, false, false, false),
            Some(ExecutionTrayKind::Initialize)
        );
        assert_eq!(
            tray(true, false, false, true, false),
            Some(ExecutionTrayKind::Branches)
        );
        assert_eq!(tray(false, false, false, false, false), None);
        assert_eq!(tray(true, true, false, false, false), None);
        assert_eq!(tray(true, false, true, false, false), None);
    }

    #[test]
    fn a_surface_that_picks_its_project_keeps_the_tray_for_chats() {
        // Without a project heading the tray carries the project choice, so a
        // chat still shows it; the git rows follow the same rules as before.
        assert_eq!(
            tray(true, false, true, false, true),
            Some(ExecutionTrayKind::ProjectOnly)
        );
        assert_eq!(
            tray(true, false, false, true, true),
            Some(ExecutionTrayKind::Branches)
        );
        assert_eq!(
            tray(true, false, false, false, true),
            Some(ExecutionTrayKind::Initialize)
        );
        // Sent or sending sessions keep their project: no tray at all.
        assert_eq!(tray(false, false, true, true, true), None);
        assert_eq!(tray(true, true, false, true, true), None);
    }

    #[test]
    fn setting_filter_never_replaces_the_trigger_query_after_back() {
        assert_eq!(composer_view_query(true, "", "opus"), "opus");
        assert_eq!(composer_view_query(false, "", "opus"), "");
        assert_eq!(composer_view_query(false, "src/", "high"), "src/");
    }

    #[test]
    fn setting_selection_removes_only_the_trigger_without_an_atom_space() {
        assert_eq!(remove_composer_setting_trigger("@", 0..1), ("".into(), 0));
        assert_eq!(
            remove_composer_setting_trigger("Use @model now", 4..10),
            ("Use  now".into(), 4)
        );
    }

    #[test]
    fn annotations_append_with_separators_independent_of_the_caret() {
        assert_eq!(
            append_composer_annotation_space("hello"),
            ("hello  ".into(), 7, 6)
        );
        assert_eq!(
            append_composer_annotation_space("hello "),
            ("hello  ".into(), 7, 6)
        );
        assert_eq!(append_composer_annotation_space(""), (" ".into(), 1, 0));
    }

    #[test]
    fn composer_requires_a_workspace_but_cleaned_worktrees_stay_usable() {
        assert!(!composer_has_destination(false, false, false));
        assert!(composer_has_destination(true, false, false));
        assert!(composer_has_destination(false, true, false));
        assert!(composer_has_destination(false, false, true));
    }
}
